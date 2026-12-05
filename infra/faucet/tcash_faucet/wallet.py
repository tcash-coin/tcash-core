"""A small JSON-RPC client for `tcash-wallet` (the TCASH fork of Zallet; CHANGES ZL*).

The faucet uses only these wallet methods: `getwalletstatus`, `z_getbalanceforaccount`,
`z_sendmany`, `z_getoperationstatus`, `z_getoperationresult` and `z_viewtransaction`. The wallet
holds the keys; the faucet holds only the RPC login, which should be a wallet that holds nothing but
the faucet's account.
"""

import base64
import json
import socket
import urllib.error
import urllib.request


class WalletError(Exception):
    """An RPC error from the wallet (`code` is the JSON-RPC error code), or a failed call (`code` is
    None).

    `not_sent` is True only when the request provably never reached the wallet's RPC handler (the
    connection was refused, the name didn't resolve, or the login was refused). Any other failure
    without a code (a timeout, a reset, a truncated or non-JSON reply, a proxy error) may come
    after the wallet acted on the call (audit FC-10)."""

    def __init__(self, message, code=None, not_sent=False):
        super().__init__(message)
        self.code = code
        self.not_sent = not_sent


def _never_reached(reason):
    """Whether a urllib failure reason means the request was never delivered."""
    return isinstance(reason, (ConnectionRefusedError, socket.gaierror))


class WalletRpc:
    def __init__(self, url, user, password, timeout=60):
        self.url = url
        self.timeout = timeout
        token = base64.b64encode(f"{user}:{password}".encode()).decode()
        self.headers = {"Content-Type": "application/json", "Authorization": f"Basic {token}"}
        self._id = 0

    def call(self, method, params=()):
        self._id += 1
        body = json.dumps({"jsonrpc": "2.0", "id": self._id, "method": method, "params": list(params)}).encode()
        req = urllib.request.Request(self.url, data=body, headers=self.headers, method="POST")
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                reply = json.loads(resp.read())
        except urllib.error.HTTPError as e:
            # jsonrpsee answers RPC errors with HTTP 200, but a proxy or an auth failure may not.
            try:
                reply = json.loads(e.read())
            except (ValueError, OSError):
                # 401/403: the wallet's authentication refused the call before running it.
                raise WalletError(f"wallet RPC {method}: HTTP {e.code}", not_sent=e.code in (401, 403)) from None
        except urllib.error.URLError as e:
            raise WalletError(f"wallet RPC {method}: {e}", not_sent=_never_reached(e.reason)) from None
        except (OSError, ValueError) as e:
            raise WalletError(f"wallet RPC {method}: {e}", not_sent=isinstance(e, ConnectionRefusedError)) from None
        error = reply.get("error") if isinstance(reply, dict) else None
        if error:
            raise WalletError(f"{method}: {error.get('message', error)}", error.get("code"))
        if not isinstance(reply, dict) or "result" not in reply:
            raise WalletError(f"wallet RPC {method}: malformed reply")
        return reply["result"]
