'use strict';

// TCASH (CHANGES POOL-10, audit FC-33d/e/f): website and default-config hardening.
const assert = require('assert');
const fs = require('fs');
const net = require('net');
const path = require('path');
const test = require('node:test');
JSON.minify = JSON.minify || require('node-json-minify');
const createRedisClient = require('../libs/createRedisClient.js');

const root = path.join(__dirname, '..');

test('POOL-10: every CDN script and stylesheet is pinned with an integrity hash over https', () => {
    const html = fs.readFileSync(path.join(root, 'website', 'index.html'), 'utf8');
    const tags = html.match(/<(script|link)[^>]*cdnjs[^>]*>/g);
    assert.strictEqual(tags.length, 5);
    for (const tag of tags) {
        assert.match(tag, /(src|href)="https:\/\/cdnjs\.cloudflare\.com\//, tag);
        assert.match(tag, /integrity="sha384-[A-Za-z0-9+/]{64}"/, tag);
        assert.match(tag, /crossorigin="anonymous"/, tag);
    }
});

test('POOL-10: the upstream config.json is safe when used by default', () => {
    const config = JSON.parse(JSON.minify(fs.readFileSync(path.join(root, 'config.json'), 'utf8')));
    assert.strictEqual(config.website.host, '127.0.0.1');
    assert.strictEqual(config.website.adminCenter.enabled, false);
    assert.notStrictEqual(config.website.adminCenter.password, 'password');
});

test('POOL-10: no dumpprivkey at start unless the key generator is switched on', () => {
    const source = fs.readFileSync(path.join(root, 'libs', 'website.js'), 'utf8');
    assert.match(source, /if \(websiteConfig\.keyGenerator === true\)\s*\n\s*buildKeyScriptPage\(\);/);
    assert.strictEqual(source.match(/^\s*buildKeyScriptPage\(\);/mg).length, 1, 'no ungated call');
});

test('POOL-10: a Redis connection error does not throw out of the process', async () => {
    const server = net.createServer();
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    await new Promise(resolve => server.close(resolve));
    const original = console.error;
    const logged = [];
    console.error = line => logged.push(line);
    const client = createRedisClient({host: '127.0.0.1', port: port});
    try {
        await new Promise(resolve => setTimeout(resolve, 300));
        assert.ok(logged.some(line => /ECONNREFUSED/.test(line)), 'the error is logged');
    } finally {
        console.error = original;
        client.end(false);
    }
});
