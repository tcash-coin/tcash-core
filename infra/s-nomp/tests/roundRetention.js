'use strict';

// TCASH (CHANGES POOL-8, audit FC-33a): found blocks and their rounds are bounded in Redis while
// payouts are off. An in-memory stand-in for the few Redis commands used. Set REDIS_PORT to run
// the same check against a real Redis (it uses the `pooltest_retention` keys and deletes them).
const assert = require('assert');
const test = require('node:test');
const roundRetention = require('../libs/roundRetention.js');

function fakeRedis() {
    const sets = new Map();
    const keys = new Map();
    return {
        sets, keys,
        smembers: (key, cb) => cb(null, Array.from(sets.get(key) || [])),
        multi: commands => ({
            exec: cb => {
                for (const [cmd, key, ...args] of commands) {
                    if (cmd === 'srem') args.forEach(a => sets.get(key).delete(a));
                    else if (cmd === 'del') keys.delete(key);
                    else throw new Error('unexpected ' + cmd);
                }
                cb(null);
            }
        })
    };
}

function seed(redis, coin, heights) {
    const members = new Set();
    for (const h of heights) {
        members.add(['hash' + h, 'tx' + h, h, 'Tm.rig', 1700000000000 + h].join(':'));
        redis.keys.set(coin + ':shares:round' + h, {});
        redis.keys.set(coin + ':shares:times' + h, {});
    }
    redis.sets.set(coin + ':blocksPending', members);
}

const trim = (redis, coin, keep) => new Promise((resolve, reject) =>
    roundRetention.trimRounds(redis, coin, keep, (e, removed) => e ? reject(e) : resolve(removed)));

test('POOL-8: only the newest blocks and their rounds are kept', async () => {
    const redis = fakeRedis();
    seed(redis, 'tcash_testnet', [5, 1, 9, 3, 7, 2]);
    const removed = await trim(redis, 'tcash_testnet', 3);
    assert.deepStrictEqual(removed.map(m => +m.split(':')[2]).sort((a, b) => a - b), [1, 2, 3]);
    const left = Array.from(redis.sets.get('tcash_testnet:blocksPending')).map(m => +m.split(':')[2]).sort();
    assert.deepStrictEqual(left, [5, 7, 9]);
    for (const h of [1, 2, 3]) assert.ok(!redis.keys.has('tcash_testnet:shares:round' + h));
    for (const h of [5, 7, 9]) {
        assert.ok(redis.keys.has('tcash_testnet:shares:round' + h));
        assert.ok(redis.keys.has('tcash_testnet:shares:times' + h));
    }
    assert.deepStrictEqual(await trim(redis, 'tcash_testnet', 3), [], 'nothing more to trim');
});

test('POOL-8: an orphaned sibling at a kept height does not delete that round', async () => {
    const redis = fakeRedis();
    seed(redis, 'c', [4, 5]);
    redis.sets.get('c:blocksPending').add('otherhash:tx:5:Tm.rig2:1');
    await trim(redis, 'c', 1);
    assert.ok(redis.keys.has('c:shares:round5'));
    assert.ok(!redis.keys.has('c:shares:round4'));
});

test('POOL-8: against a real Redis (REDIS_PORT)', {skip: !process.env.REDIS_PORT}, async () => {
    const redis = require('redis').createClient(+process.env.REDIS_PORT, '127.0.0.1');
    const coin = 'pooltest_retention';
    const run = (cmds) => new Promise((resolve, reject) => redis.multi(cmds).exec((e, r) => e ? reject(e) : resolve(r)));
    try {
        const cmds = [['del', coin + ':blocksPending']];
        for (let h = 1; h <= 10; h++) {
            cmds.push(['sadd', coin + ':blocksPending', ['h' + h, 't', h, 'Tm.rig', 1].join(':')]);
            cmds.push(['hset', coin + ':shares:round' + h, 'Tm.rig', 1]);
            cmds.push(['hset', coin + ':shares:times' + h, 'Tm.rig', 1]);
        }
        await run(cmds);
        const removed = await trim(redis, coin, 4);
        assert.strictEqual(removed.length, 6);
        const [card, oldRound, newRound] = await run([['scard', coin + ':blocksPending'],
            ['exists', coin + ':shares:round6'], ['exists', coin + ':shares:round7']]);
        assert.deepStrictEqual([card, oldRound, newRound], [4, 0, 1]);
    } finally {
        const cleanup = [['del', coin + ':blocksPending']];
        for (let h = 1; h <= 10; h++) cleanup.push(['del', coin + ':shares:round' + h], ['del', coin + ':shares:times' + h]);
        await run(cleanup);
        redis.quit();
    }
});
