// LiveStats: one global Durable Object (SQLite-backed, so it runs on the Workers Free plan) that pushes every new
// stats.json to open web pages over WebSockets. It uses the Hibernation API: idle sockets cost no duration, and a
// client keepalive "ping" is answered by the runtime ("pong") without waking the object.
//
// It's reachable only through the Worker (src/index.js), which checks the Origin before forwarding:
//   GET  https://live/connect     with Upgrade: websocket → sends the latest stats.json, then each new one
//   POST https://live/broadcast   body = a validated stats.json → stores it and sends it to every socket
// Aggregates only: nothing about clients (addresses, origins, counts per client) is logged or stored.

export const MAX_SOCKETS = 2000;
const LATEST = "latest";

export class LiveStats {
  constructor(ctx, env) {
    this.ctx = ctx;
    this.env = env;
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request) {
    const { pathname } = new URL(request.url);
    if (pathname === "/connect") return this.connect(request);
    if (pathname === "/broadcast" && request.method === "POST") return this.broadcast(await request.text());
    return new Response("not found", { status: 404 });
  }

  async connect(request) {
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return new Response("upgrade required", { status: 426 });
    if (this.ctx.getWebSockets().length >= MAX_SOCKETS) {
      return new Response("too many live connections; poll /api/testnet/stats.json", {
        status: 503,
        headers: { "retry-after": "60" },
      });
    }
    const [client, server] = Object.values(new WebSocketPair());
    this.ctx.acceptWebSocket(server);
    const latest = await this.latest();
    if (latest) server.send(latest);
    return new Response(null, { status: 101, webSocket: client });
  }

  // The newest body: kept in this object's own storage, falling back to R2 the first time.
  async latest() {
    const stored = await this.ctx.storage.get(LATEST);
    if (stored) return stored;
    const object = await this.env.STATS.get("testnet/stats.json");
    return object ? object.text() : null;
  }

  async broadcast(body) {
    await this.ctx.storage.put(LATEST, body);
    let sent = 0;
    for (const socket of this.ctx.getWebSockets()) {
      try {
        socket.send(body);
        sent += 1;
      } catch {
        // The socket is closing; the runtime removes it.
      }
    }
    return new Response(null, { status: 204, headers: { "x-sent": String(sent) } });
  }

  // Clients never need to send anything. "ping" is answered by the auto-response without reaching this
  // handler, so anything that does reach it (another word, or more than 16 bytes) closes the socket.
  async webSocketMessage(socket) {
    socket.close(1008, "clients don't send messages");
  }

  async webSocketClose(socket, code) {
    try {
      socket.close(code === 1005 || code === 1006 ? 1000 : code, "closing");
    } catch {
      // Already closed (the runtime may reply to the close itself).
    }
  }

  async webSocketError(socket) {
    try {
      socket.close(1011, "error");
    } catch {
      // Already closed.
    }
  }
}
