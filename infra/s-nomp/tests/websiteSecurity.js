'use strict';

// TCASH (CHANGES POOL-7, audit FC-22): the miner page can't be used for stored or reflected XSS.
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const test = require('node:test');
const dot = require('dot');
const security = require('../libs/websiteSecurity.js');

const PAYLOAD = '<script>alert(1)</script>';

test('POOL-7: only address-shaped miner names are accepted', () => {
    assert.strictEqual(security.minerAddress('tmGq3Ab9'), 'tmGq3Ab9');
    assert.strictEqual(security.minerAddress('tmGq3Ab9.rig1'), 'tmGq3Ab9');
    assert.strictEqual(security.minerAddress('a'.repeat(128)), 'a'.repeat(128));
    for (const bad of [PAYLOAD, 'tm"onload="x', 'tm*', 'tm?x', '', '.rig', 'a'.repeat(129), undefined, null, 5]) {
        assert.strictEqual(security.minerAddress(bad), null, String(bad));
    }
});

test('POOL-7: the miner page is rendered per request, escaped, and leaves the shared stats alone', () => {
    dot.templateSettings.strip = false;
    const dir = path.join(__dirname, '..', 'website');
    const templates = {
        index: dot.template(fs.readFileSync(path.join(dir, 'index.html'), 'utf8')),
        miner_stats: dot.template(fs.readFileSync(path.join(dir, 'pages', 'miner_stats.html'), 'utf8'))
    };
    const shared = {pools: {}, algos: {}, global: {workers: 0, hashrate: 0}};
    const context = {stats: shared, poolConfigs: {}, portalConfig: {website: {stratumHost: 'pool.example'}}};
    const page = security.renderMinerPage(templates, context, 'tmGq3Ab9', []);
    assert.ok(page.includes('tmGq3Ab9'));
    assert.strictEqual(shared.address, undefined, 'the address must not be stored on the shared stats');
    // Defence in depth: even an unvalidated value is HTML-escaped by the template.
    const escaped = security.renderMinerPage(templates, context, PAYLOAD, []);
    assert.ok(!escaped.includes(PAYLOAD));
    assert.ok(escaped.includes('&#60;script&#62;') || escaped.includes('&lt;script&gt;'));
});

test('POOL-7: every response carries a content security policy', () => {
    const headers = {};
    let called = false;
    security.securityHeaders({}, {setHeader: (k, v) => { headers[k] = v; }}, () => { called = true; });
    assert.ok(called);
    assert.match(headers['Content-Security-Policy'], /object-src 'none'/);
    assert.match(headers['Content-Security-Policy'], /frame-ancestors 'none'/);
    assert.strictEqual(headers['X-Content-Type-Options'], 'nosniff');
});
