'use strict';

// TCASH config checks (CHANGES TB14g): the shipped TCASH coin and pool configs mine TcashPoW
// (200, 9), keep payouts off, stay in stratum-pool's working difficulty range, and init.js reads
// configs from SNOMP_CONFIG / SNOMP_POOL_CONFIGS.
var assert = require('assert');
var fs = require('fs');
var os = require('os');
var path = require('path');
var childProcess = require('child_process');
JSON.minify = JSON.minify || require('node-json-minify');
require('stratum-pool/lib/algoProperties.js');
var JobManager = require('stratum-pool/lib/jobManager.js');

var root = path.join(__dirname, '..');
var read = function (file) {
    return JSON.parse(JSON.minify(fs.readFileSync(path.join(root, file), 'utf8')));
};

// 1. Coin files: TCASH's PoW, accepted by stratum-pool's parameter check.
['coins/tcash/testnet.json', 'coins/tcash/regtest.json'].forEach(function (file) {
    var coin = read(file);
    assert.deepStrictEqual(coin.parameters, {N: 200, K: 9, personalization: 'TcashPoW'}, file);
    assert.strictEqual(coin.algorithm, 'equihash', file);
    assert.strictEqual(coin.symbol, 'TCSH', file + ': ticker (PLAN P29)');
    assert.strictEqual(coin.hasGetInfo, true, file + ': Zebra RPCs');
    assert.strictEqual(coin.requireShielding, true, file + ': coinbase must be shielded (P6)');
    assert.strictEqual(coin.payFoundersReward, false, file);
    assert.strictEqual(coin.vFundingStreams, false, file);
    assert.doesNotThrow(function () { new JobManager({coin: coin}); }, file);
});

// 2. Pool config: payouts off, daemon coinbase (no reward recipients or poolHex), TCASH ports.
var pool = read('tcash/pool_configs/tcash_testnet.json');
assert.strictEqual(pool.coin, 'tcash/testnet.json');
assert.strictEqual(pool.paymentProcessing.enabled, false, 'payouts are off at launch (plan §6a Q8)');
assert.deepStrictEqual(pool.rewardRecipients, {});
assert.strictEqual(pool.daemons.length, 1);
assert.strictEqual(pool.daemons[0].port, 18532, 'TCASH Testnet RPC port');
assert.strictEqual(pool.daemons[0].host, '127.0.0.1', 'keep zebrad RPC on localhost');
var portal = read('tcash/config.example.json');
assert.strictEqual(portal.defaultPoolConfigs.poolHex, '');
assert.strictEqual(portal.defaultPoolConfigs.validateWorkerUsername, false);
assert.strictEqual(portal.defaultPoolConfigs.banning.enabled, true);

// stratum-pool sends a share target of diff1 / difficulty as 64 hex digits (diff1 = 2^243 - 1).
// Below 2^-13 that exceeds 2^256 and the encoding breaks, so every difficulty must stay above it.
var minDifficulty = Math.pow(2, -13);
Object.keys(pool.ports).forEach(function (port) {
    var settings = pool.ports[port];
    assert.ok(settings.diff > minDifficulty, port + ': diff');
    if (settings.varDiff) {
        assert.ok(settings.varDiff.minDiff > minDifficulty, port + ': varDiff.minDiff');
        assert.ok(settings.varDiff.maxDiff >= settings.diff, port + ': varDiff.maxDiff');
    }
});

// 3. init.js uses SNOMP_CONFIG: with a missing file it names that file and exits without starting.
var missing = path.join(os.tmpdir(), 'tcash-snomp-missing-' + process.pid + '.json');
var out = childProcess.execFileSync(process.execPath, ['init.js'], {
    cwd: root, env: Object.assign({}, process.env, {SNOMP_CONFIG: missing}), encoding: 'utf8'
});
assert.ok(out.indexOf(missing + ' file does not exist') !== -1, out);

console.log('TCASH coin, pool config and config-path checks passed.');
