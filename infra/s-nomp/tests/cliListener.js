'use strict';

// TCASH (CHANGES POOL-9, audit FC-33c): a bad line on the CLI port can't kill the master.
const assert = require('assert');
const net = require('net');
const test = require('node:test');
const CliListener = require('../libs/cliListener.js');

function send(port, text) {
    return new Promise((resolve, reject) => {
        let reply = '';
        const c = net.connect(port, '127.0.0.1', () => c.write(text));
        c.on('data', d => { reply += d; });
        c.on('close', () => resolve(reply));
        c.on('error', reject);
    });
}

test('POOL-9: malformed CLI lines get an error reply; the listener keeps working', async () => {
    const listener = new CliListener('127.0.0.1', 0);
    const commands = [];
    listener.on('command', (command, params, options, reply) => {
        commands.push(command);
        if (command === 'throws') throw new Error('boom');
        reply('ok ' + command + ' ' + params.length);
    });
    const server = listener.start();
    await new Promise(resolve => server.once('listening', resolve));
    const port = server.address().port;
    try {
        assert.strictEqual(await send(port, '{not json\n'), 'invalid command: not JSON');
        assert.strictEqual(await send(port, '5\n'), 'invalid command');
        assert.strictEqual(await send(port, '{"command":"x","params":"y"}\n'), 'invalid command');
        assert.strictEqual(await send(port, '{"command":"throws"}\n'), 'command failed');
        assert.strictEqual(await send(port, '{"command":"blocknotify"}\n'), 'ok blocknotify 0');
        assert.strictEqual(await send(port, 'x'.repeat(70 * 1024)), '', 'an over-long command is dropped');
        assert.strictEqual(await send(port, '{"command":"blocknotify","params":["c","h"]}\n'), 'ok blocknotify 2');
        assert.deepStrictEqual(commands, ['throws', 'blocknotify', 'blocknotify']);
    } finally {
        server.close();
    }
});
