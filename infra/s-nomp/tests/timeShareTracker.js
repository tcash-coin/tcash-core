'use strict';

// TCASH (CHANGES POOL-5, audit FC-04): the master's PPLNT time tracking can't be crashed by a
// worker name.
const assert = require('assert');
const test = require('node:test');
const TimeShareTracker = require('../libs/timeShareTracker.js');

function tracker() {
    let clock = 1700000000000;
    const commands = [];
    const logger = {debug: () => {}, error: () => {}};
    const t = new TimeShareTracker({
        poolConfigs: {tcash_testnet: {poolId: 'main'}},
        logger,
        redisMulti: (cmds, cb) => { commands.push(...cmds); cb(null); },
        now: () => clock
    });
    return {t, commands, advance: ms => { clock += ms; }};
}

const share = worker => ({type: 'shareTrack', thread: 1, coin: 'tcash_testnet', isValidShare: true,
    isValidBlock: false, data: {worker}});

test('POOL-5: a worker named like a built-in property rejoining after 15 minutes is tracked, not fatal', () => {
    for (const name of ['length', '__proto__', 'constructor', 'toString', 'hasOwnProperty', 'Tm1abc']) {
        const {t, commands, advance} = tracker();
        t.handle(share(name + '.rig'));
        advance(10 * 1000);
        t.handle(share(name + '.rig'));
        assert.deepStrictEqual(commands.at(-1),
            ['hincrbyfloat', 'tcash_testnet:shares:timesCurrent', name + '.main', 10], name);
        advance(16 * 60 * 1000);
        const before = commands.length;
        assert.doesNotThrow(() => t.handle(share(name + '.rig')), name);
        assert.strictEqual(commands.length, before, 'a re-join records no time');
        assert.strictEqual(t.startTime('tcash_testnet', name), 1700000000000 + 10000 + 16 * 60000, name);
    }
});

test('POOL-5: a block resets the round', () => {
    const {t, commands, advance} = tracker();
    t.handle(share('Tm1.rig'));
    t.handle({type: 'shareTrack', coin: 'tcash_testnet', isValidShare: true, isValidBlock: true, data: {worker: 'Tm1.rig'}});
    advance(5000);
    t.handle(share('Tm1.rig'));
    assert.strictEqual(commands.at(-1)[3], 0, 'first share after a block starts a new round');
});
