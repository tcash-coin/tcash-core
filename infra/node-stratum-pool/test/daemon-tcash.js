'use strict';

// TCASH audit fixes for the daemon interface (CHANGES POOL-2 onwards), against a local HTTP
// stand-in for zebrad's JSON-RPC.
const assert = require('assert');
const http = require('http');
const net = require('net');
const test = require('node:test');
const Daemon = require('../lib/daemon').interface;

async function freePort() {
    const server = net.createServer();
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    await new Promise(resolve => server.close(resolve));
    return port;
}

// A minimal zebrad stand-in: answers every method with its name; `check` may refuse a request.
async function rpcServer(port, check) {
    const requests = [];
    const server = http.createServer((req, res) => {
        let data = '';
        req.on('data', chunk => { data += chunk; });
        req.on('end', () => {
            const rpc = JSON.parse(data);
            requests.push({rpc, authorization: req.headers.authorization});
            if (check && !check(req)) {
                res.writeHead(401);
                res.end();
                return;
            }
            res.end(JSON.stringify({result: rpc.method, error: null, id: rpc.id}));
        });
    });
    await new Promise(resolve => server.listen(port, '127.0.0.1', resolve));
    return {server, requests, close: () => new Promise(resolve => server.close(resolve))};
}

function once(emitter, name, ms) {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('no ' + name + ' event')), ms);
        emitter.once(name, value => { clearTimeout(timer); resolve(value); });
    });
}

test('POOL-2: an unreachable daemon is not online, and the pool keeps trying until it is', async () => {
    const port = await freePort();
    const daemon = new Daemon([{host: '127.0.0.1', port, user: 'u', password: 'p'}], () => {});
    daemon.onlineRetryInterval = 50;
    let online = false;
    daemon.on('online', () => { online = true; });
    const failed = once(daemon, 'connectionFailed', 2000);
    daemon.init();
    const results = await failed;
    assert.strictEqual(results[0].error.type, 'offline');
    assert.strictEqual(online, false, 'an unreachable daemon must not count as online');
    // zebrad starts later: the next retry finds it.
    const rpc = await rpcServer(port);
    try {
        await once(daemon, 'online', 2000);
        assert.ok(rpc.requests.some(r => r.rpc.method === 'getpeerinfo'));
    } finally {
        await rpc.close();
    }
});

const fs = require('fs');
const os = require('os');
const path = require('path');

const basic = (user, password) => 'Basic ' + Buffer.from(user + ':' + password).toString('base64');
const call = (daemon, method) => new Promise(resolve => daemon.cmd(method, [], resolve));

test('POOL-11: zebrad credentials from a password file or its RPC cookie, re-read on each request', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'pool-rpc-auth-'));
    let expected = basic('pool', 'file secret');
    const rpc = await rpcServer(0, req => req.headers.authorization === expected);
    const port = rpc.server.address().port;
    try {
        // zebrad's rpc_user + rpc_password_file: the file may end in a newline, as zebrad trims.
        const passwordFile = path.join(dir, 'rpc-password');
        fs.writeFileSync(passwordFile, 'file secret\n', {mode: 0o600});
        const withFile = new Daemon([{host: '127.0.0.1', port, user: 'pool', passwordFile}], () => {});
        assert.strictEqual((await call(withFile, 'getinfo'))[0].response, 'getinfo');

        // zebrad's cookie: `__cookie__:<secret>`, rewritten at each zebrad start.
        const cookieFile = path.join(dir, '.cookie');
        fs.writeFileSync(cookieFile, '__cookie__:first', {mode: 0o600});
        const withCookie = new Daemon([{host: '127.0.0.1', port, cookieFile,
            user: 'ignored', password: 'ignored'}], () => {});
        expected = basic('__cookie__', 'first');
        assert.strictEqual((await call(withCookie, 'getinfo'))[0].response, 'getinfo');
        fs.writeFileSync(cookieFile, '__cookie__:second');
        expected = basic('__cookie__', 'second');
        assert.strictEqual((await call(withCookie, 'getinfo'))[0].response, 'getinfo', 'the new cookie is used');

        // A wrong secret is reported as an RPC error, as with a configured password.
        expected = basic('__cookie__', 'third');
        assert.strictEqual((await call(withCookie, 'getinfo'))[0].error.type, 'request error');

        // A missing or empty file is an error result for that request, not a crash.
        const logs = [];
        const missing = new Daemon([{host: '127.0.0.1', port, cookieFile: path.join(dir, 'none')}],
            (severity, message) => logs.push(message));
        const result = await call(missing, 'getinfo');
        assert.strictEqual(result[0].error.type, 'request error');
        assert.ok(logs.some(line => /none/.test(line)));
        fs.writeFileSync(passwordFile, '\n');
        assert.match((await call(withFile, 'getinfo'))[0].error.message, /empty/);
        assert.strictEqual(rpc.requests.length, 4, 'nothing is sent without credentials');
    } finally {
        await rpc.close();
        fs.rmSync(dir, {recursive: true, force: true});
    }
});
