'use strict';

// TCASH audit fixes for share validation (CHANGES POOL-3 onwards), with a real TCASH Regtest
// block template and a real TcashPoW solution (the fixtures of test/tcash.js).
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const test = require('node:test');
require('../lib/algoProperties');
const JobManager = require('../lib/jobManager');

const TCASH = {name: 'tcash_regtest', algorithm: 'equihash',
    parameters: {N: 200, K: 9, personalization: 'TcashPoW'}};
const template = require('./tcash-regtest-template.json');
const [share] = fs.readFileSync(path.join(__dirname, 'tcash-regtest-shares.txt'), 'utf8')
    .split('\n').filter(line => line.startsWith('solution ')).map(line => {
        const [, header, solution] = line.trim().split(/\s+/);
        return {nonce: header.slice(216), solution: 'fd4005' + solution};
    });

async function manager(rpcData) {
    const m = new JobManager({coin: TCASH});
    m.shares = [];
    m.on('share', s => m.shares.push(s));
    assert.strictEqual(await m.processTemplate(Object.assign(
        JSON.parse(JSON.stringify(template)), rpcData || {})), true);
    return m;
}

function submit(m, overrides) {
    const job = m.currentJob;
    const s = Object.assign({jobId: job.jobId, nTime: job.getJobParams()[5],
        nonce: share.nonce, soln: share.solution}, overrides || {});
    return m.processShare(s.jobId, null, 1e-9, '', '00', s.nTime, s.nonce, '127.0.0.1', 3333,
        'Tm.worker', s.soln);
}

test('POOL-3: one solved puzzle is credited once, whatever its length prefix or hex case', async () => {
    const m = await manager();
    assert.strictEqual(submit(m).result, true, 'the real share is valid');
    const body = share.solution.slice(6);
    // Respelled prefixes: each used to be a "new" share with a fresh hash.
    for (const prefix of ['fd4006', '000000', 'fdffff', 'FD4105']) {
        assert.deepStrictEqual(submit(m, {soln: prefix + body}).error,
            [20, 'invalid solution length prefix'], prefix);
    }
    for (const prefix of ['zz4005', 'fd40g5', 'fd40 5']) {
        assert.deepStrictEqual(submit(m, {soln: prefix + body}).error, [20, 'invalid hex in solution'], prefix);
    }
    // The same bytes in upper case are the same share.
    assert.deepStrictEqual(submit(m, {soln: 'FD4005' + body.toUpperCase()}).error, [22, 'duplicate share']);
    assert.deepStrictEqual(submit(m, {nonce: share.nonce.toUpperCase()}).error, [22, 'duplicate share']);
    assert.deepStrictEqual(submit(m, {nonce: 'x'.repeat(64)}).error, [20, 'invalid hex in ntime or nonce']);
    assert.strictEqual(m.shares.filter(s => !s.error).length, 1, 'exactly one credited share');
});

test('POOL-4: a solution is credited once per previous block, not once per job', async () => {
    const m = await manager();
    const first = m.currentJob;
    assert.strictEqual(submit(m).result, true);
    // A later job for the same block whose header is unchanged (only the share target moved):
    // the same solution is valid for it, and used to be credited again under the new job ID.
    const next = JSON.parse(JSON.stringify(template));
    next.target = '0' + next.target.slice(0, -1);
    assert.strictEqual(await m.processTemplate(next), true);
    assert.notStrictEqual(m.currentJob.jobId, first.jobId);
    assert.deepStrictEqual(submit(m).error, [22, 'duplicate share']);
    assert.deepStrictEqual(submit(m, {jobId: first.jobId}).error, [22, 'duplicate share']);
    assert.strictEqual(m.shares.filter(s => !s.error).length, 1);
});

test('POOL-4: nTime may not exceed the template maxtime', async () => {
    const m = await manager({maxtime: template.curtime - 1});
    assert.deepStrictEqual(submit(m).error, [20, 'ntime out of range']);
});
