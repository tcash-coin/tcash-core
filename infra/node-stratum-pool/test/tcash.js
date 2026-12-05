'use strict';

// TCASH checks (CHANGES TB14f): the pool needs an explicit personalization, accepts TcashPoW
// shares for a real TCASH Regtest block template, and rejects a stock Zcash miner's shares.
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const algos = require('../lib/algoProperties');
const JobManager = require('../lib/jobManager');

const TCASH = {name: 'tcash_regtest', algorithm: 'equihash',
    parameters: {N: 200, K: 9, personalization: 'TcashPoW'}};
const template = require('./tcash-regtest-template.json');
const [tcashShare, zcashShare] = fs.readFileSync(path.join(__dirname, 'tcash-regtest-shares.txt'), 'utf8')
    .split('\n').filter(line => line.startsWith('solution ')).map(line => {
        const [, header, solution] = line.trim().split(/\s+/);
        // The pool takes the solution with its CompactSize prefix (fd4005), as stratum sends it.
        return {nonce: header.slice(216), solution: 'fd4005' + solution};
    });

// 1. No silent ZcashPoW fallback: the coin config must name all three parameters.
for (const parameters of [undefined, {N: 200, K: 9}, {N: 200, K: 9, personalization: 'Tcash'},
    {N: 200, K: 9, personalization: 'TcashPoW!'}, {K: 9, personalization: 'TcashPoW'},
    {N: '200', K: 9, personalization: 'TcashPoW'}]) {
    assert.throws(() => new JobManager({coin: {name: 'x', algorithm: 'equihash', parameters}}),
        /parameters/, JSON.stringify(parameters));
}
assert.throws(() => new JobManager({coin: {name: 'x', algorithm: 'equihash',
    parameters: {N: 210, K: 9, personalization: 'TcashPoW'}}}), /Unsupported Equihash parameters/);
assert.deepStrictEqual(Object.keys(algos).sort(), ['equihash', 'sha256'],
    'the parameter helper must not show up as an algorithm');

async function shares(coin) {
    const manager = new JobManager({coin: coin});
    const events = [];
    manager.on('share', (share, blockHex) => events.push({share, blockHex}));
    assert.strictEqual(await manager.processTemplate(JSON.parse(JSON.stringify(template))), true);
    const job = manager.currentJob;
    const nTime = job.getJobParams()[5];
    // The job carries TCASH's parameters to miners that read them (s-nomp's "pers auto").
    assert.deepStrictEqual(job.getJobParams().slice(8), ['200_9', coin.parameters.personalization]);
    const submit = share => manager.processShare(job.jobId, null, 1e-9, '', '00', nTime,
        share.nonce, '127.0.0.1', 3333, 'Tm.worker', share.solution);
    return {job, events, tcash: submit(tcashShare), zcash: submit(zcashShare)};
}

(async () => {
    // 2. The TCASH pool: the TcashPoW share is valid (here also a block: Regtest's target is easy);
    //    the ZcashPoW share is an invalid solution.
    const tcash = await shares(TCASH);
    assert.strictEqual(tcash.tcash.error, null);
    assert.strictEqual(tcash.tcash.result, true);
    assert.deepStrictEqual(tcash.zcash.error, [20, 'invalid solution']);
    const block = tcash.events[0].blockHex;
    assert.ok(block, 'a TcashPoW share under the Regtest target is a block candidate');
    // The block keeps zebrad's coinbase unchanged: it follows the 140-byte header and the
    // fd4005-prefixed solution, after a 1-byte transaction count.
    const coinbase = template.coinbasetxn.data;
    assert.strictEqual(block.slice((140 + 3 + 1344) * 2, (140 + 3 + 1344 + 1) * 2), '01');
    assert.strictEqual(block.slice((140 + 3 + 1344 + 1) * 2), coinbase);
    // The coinbase is a v6 transaction with TCASH's consensus branch ID (bytes 8..12, little-endian).
    assert.strictEqual(coinbase.slice(0, 8), '06000080');
    const branch = Buffer.from(coinbase.slice(16, 24), 'hex').reverse().toString('hex');
    assert.strictEqual(branch, template._branchid);

    // 3. Control: the same shares under a Zcash-configured pool behave the other way round, so
    //    the result above comes from the personalization alone.
    const zcash = await shares({name: 'zcash', algorithm: 'equihash',
        parameters: {N: 200, K: 9, personalization: 'ZcashPoW'}});
    assert.deepStrictEqual(zcash.tcash.error, [20, 'invalid solution']);
    assert.strictEqual(zcash.zcash.result, true);

    console.log('TCASH personalization, share and block checks passed.');
})().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
