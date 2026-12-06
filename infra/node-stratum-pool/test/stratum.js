'use strict';

// TCASH audit fixes for the stratum server (CHANGES POOL-1 onwards). Real sockets on loopback
// against lib/stratum.js; no daemon, no Redis.
const assert = require('assert');
const net = require('net');
const test = require('node:test');
require('../lib/algoProperties');
const stratum = require('../lib/stratum');

// A stratum server fed by our own loopback listener (the library's listeners need fixed ports).
async function startServer(options, authorize) {
    const server = new stratum.Server(Object.assign({ports: {}, connectionTimeout: 600},
        options || {}), authorize || ((ip, port, name, pass, cb) => cb({error: null, authorized: true})));
    const events = [];
    server.on('client.connected', client => {
        for (const name of ['malformedMessage', 'clientError', 'socketFlooded', 'kickedBannedIP',
            'triggerBan', 'connectionLimit', 'handshakeTimeout']) {
            client.on(name, value => events.push({name, value}));
        }
        client.on('subscription', (params, cb) => cb(null, '01020304', '01020304'));
        client.on('submit', (params, cb) => cb(null, true));
    });
    server.on('connectionLimit', (ip, reason) => events.push({name: 'connectionLimit', value: reason}));
    const listener = net.createServer(socket => server.handleNewClient(socket));
    await new Promise(resolve => listener.listen(0, '127.0.0.1', resolve));
    const close = () => listener.close();
    open.add(close);
    return {server, events, port: listener.address().port, close};
}

function connect(port) {
    const socket = net.connect(port, '127.0.0.1');
    socket.setEncoding('utf8');
    const lines = [];
    let buffer = '';
    let waiters = [];
    let closed = false;
    socket.on('data', data => {
        buffer += data;
        let index;
        while ((index = buffer.indexOf('\n')) !== -1) {
            lines.push(JSON.parse(buffer.slice(0, index)));
            buffer = buffer.slice(index + 1);
        }
        waiters.forEach(w => w());
    });
    socket.on('close', () => { closed = true; waiters.forEach(w => w()); });
    socket.on('error', () => {});
    open.add(() => socket.destroy());
    const until = (predicate, what) => new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('timed out waiting for ' + what)), 3000);
        const check = () => {
            const value = predicate();
            if (value !== undefined && value !== false) {
                clearTimeout(timer);
                waiters = waiters.filter(w => w !== check);
                resolve(value);
            }
        };
        waiters.push(check);
        check();
    });
    return {
        socket, lines,
        connected: new Promise(resolve => socket.on('connect', resolve)),
        send: obj => socket.write((typeof obj === 'string' ? obj : JSON.stringify(obj)) + '\n'),
        reply: id => until(() => lines.find(line => line.id === id), 'reply ' + id),
        closed: () => until(() => closed, 'close'),
        isClosed: () => closed,
        end: () => socket.destroy()
    };
}

// Every listener and client is closed after each test, even a failing one, so a regression
// fails the run instead of leaving it hanging.
const open = new Set();
test.afterEach(() => {
    for (const close of open) close();
    open.clear();
});

const SHARE = ['Tm.worker', 'cccd', '01000000', '00'.repeat(28), 'fd4005' + '00'.repeat(1344)];

test('POOL-1: malformed authorize and submit requests get an error, not a dead worker', async () => {
    const pool = await startServer();
    const bad = [
        {id: 1, method: 'mining.authorize'},
        {id: 2, method: 'mining.authorize', params: null},
        {id: 3, method: 'mining.authorize', params: []},
        {id: 4, method: 'mining.authorize', params: [123, 'x']},
        {id: 5, method: 'mining.authorize', params: [{toString: 1}]},
        {id: 6, method: 'mining.authorize', params: ['Tm.w', {}]},
        {id: 7, method: 'mining.authorize', params: ['!!!']},
        {id: 8, method: 'mining.authorize', params: ['T'.repeat(129)]},
        {id: 9, method: 'mining.submit'},
        {id: 10, method: 'mining.submit', params: [1, 2, 3, 4, 5]},
        {id: 11, method: 'mining.submit', params: SHARE.slice(0, 4)},
        {id: 12, method: 'mining.submit', params: SHARE.slice(0, 4).concat([{length: 2694}])},
        {id: 13, method: 'mining.submit', params: SHARE.slice(0, 4).concat(['0'.repeat(5000)])}
    ];
    const client = connect(pool.port);
    await client.connected;
    for (const message of bad) {
        client.send(message);
        const reply = await client.reply(message.id);
        assert.deepStrictEqual(reply.error, [20, 'invalid parameters', null], JSON.stringify(message));
        assert.strictEqual(reply.result, null);
    }
    // Non-object messages are reported and ignored.
    for (const message of ['5', 'null', '"text"', '[]', '{"id":20}']) client.send(message);
    // The same connection still works: a valid authorize is accepted.
    client.send({id: 30, method: 'mining.authorize', params: ['Tm.worker', 'x']});
    assert.strictEqual((await client.reply(30)).result, true);
    assert.ok(pool.events.filter(e => e.name === 'malformedMessage').length >= 4);
    client.end();
    pool.close();
});

test('POOL-1: an exception while handling a request drops only that connection', async () => {
    const pool = await startServer({}, () => { throw new Error('authorizer failed'); });
    const first = connect(pool.port);
    await first.connected;
    first.send({id: 1, method: 'mining.authorize', params: ['Tm.worker', 'x']});
    await first.closed();
    assert.ok(pool.events.some(e => e.name === 'clientError'));
    const second = connect(pool.port);
    await second.connected;
    second.send({id: 1, method: 'mining.subscribe', params: []});
    assert.deepStrictEqual((await second.reply(1)).result, [null, '01020304']);
    second.end();
    pool.close();
});

test('POOL-6: only an authorized connection may submit', async () => {
    const pool = await startServer();
    const client = connect(pool.port);
    await client.connected;
    client.send({id: 1, method: 'mining.subscribe', params: []});
    await client.reply(1);
    client.send({id: 2, method: 'mining.submit', params: SHARE});
    assert.deepStrictEqual((await client.reply(2)).error, [24, 'unauthorized worker', null]);
    client.send({id: 3, method: 'mining.authorize', params: ['Tm.worker', 'x']});
    await client.reply(3);
    client.send({id: 4, method: 'mining.submit', params: SHARE});
    assert.strictEqual((await client.reply(4)).result, true);
});

async function accepted(port) {
    const client = connect(port);
    await client.connected;
    client.send({id: 1, method: 'mining.subscribe', params: []});
    // A refused connection is closed without a reply.
    await new Promise(resolve => setTimeout(resolve, 100));
    return client.lines.length > 0 ? client : (client.end(), null);
}

test('POOL-6: per-IP and global connection caps', async () => {
    const perIP = await startServer({maxConnectionsPerIP: 2, maxConnections: 0});
    const a = await accepted(perIP.port);
    const b = await accepted(perIP.port);
    assert.ok(a && b);
    assert.strictEqual(await accepted(perIP.port), null, 'a third connection from one IP is refused');
    assert.ok(perIP.events.some(e => e.name === 'connectionLimit' && /maxConnectionsPerIP/.test(e.value)));
    a.end();
    await new Promise(resolve => setTimeout(resolve, 50));
    assert.ok(await accepted(perIP.port), 'a slot is free again once a connection closes');

    const global = await startServer({maxConnectionsPerIP: 0, maxConnections: 3});
    for (let i = 0; i < 3; i++) assert.ok(await accepted(global.port));
    assert.strictEqual(await accepted(global.port), null, 'the fourth connection is refused');
    assert.deepStrictEqual(global.server.getConnectionCounts().total, 3);
    assert.ok(global.events.some(e => e.name === 'connectionLimit' && /maxConnections\)/.test(e.value)));
});

test('POOL-6: a connection that does not authorize in time is closed', async () => {
    const pool = await startServer({handshakeTimeout: 0.2});
    const idle = connect(pool.port);
    const miner = connect(pool.port);
    await Promise.all([idle.connected, miner.connected]);
    miner.send({id: 1, method: 'mining.authorize', params: ['Tm.worker', 'x']});
    await miner.reply(1);
    await idle.closed();
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.strictEqual(miner.isClosed(), false, 'an authorized miner stays connected');
});

test('POOL-6: bad shares are counted per IP, so reconnecting does not escape the ban', async () => {
    const pool = await startServer({banning: {enabled: true, time: 600, invalidPercent: 50,
        checkThreshold: 4, purgeInterval: 300}});
    for (let round = 0; round < 2; round++) {
        const client = connect(pool.port);
        await client.connected;
        for (const id of [1, 2]) {
            client.send({id, method: 'mining.submit', params: [1]});
            if (round === 0 || id === 1) await client.reply(id);
        }
        if (round === 0) client.end();
        else await client.closed();
    }
    assert.ok(pool.events.some(e => e.name === 'triggerBan'));
    const after = connect(pool.port);
    await after.closed();
    assert.ok(pool.events.some(e => e.name === 'kickedBannedIP'));
});

test('POOL-9: a ban lasts banning.time seconds, not milliseconds', async () => {
    const pool = await startServer({banning: {enabled: true, time: 1, invalidPercent: 50,
        checkThreshold: 2, purgeInterval: 0.05}});
    const client = connect(pool.port);
    await client.connected;
    client.send({id: 1, method: 'mining.submit', params: [1]});
    client.send({id: 2, method: 'mining.submit', params: [1]});
    await client.closed();
    assert.ok(pool.events.some(e => e.name === 'triggerBan'));
    // Several purge passes later, still well inside the 1 s ban.
    await new Promise(resolve => setTimeout(resolve, 300));
    const again = connect(pool.port);
    await again.closed();
    assert.ok(pool.events.some(e => e.name === 'kickedBannedIP'), 'the ban must not be purged early');
});
