// TCASH checks (CHANGES TB14e): the pool must accept TcashPoW solutions and reject Zcash ones.
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const ev = require('bindings')('equihashverify.node');

// Reads `solution <140-byte header hex> <1344-byte solution hex>` lines (nheqminer -s format).
function fixture(name) {
    return fs.readFileSync(path.join(__dirname, 'fixtures', name), 'utf8')
        .split('\n')
        .filter((line) => line.startsWith('solution '))
        .map((line) => {
            const [, header, solution] = line.trim().split(/\s+/);
            return {header: Buffer.from(header, 'hex'), solution: Buffer.from(solution, 'hex')};
        });
}

describe('equihashverify on TCASH', function () {
    const tcash = fixture('tcashpow_200_9.txt');
    const zcash = fixture('zcashpow_200_9.txt');
    const nheqminer = fixture('nheqminer_cpu_generic_200_9.txt');

    it('has well-formed fixtures', function () {
        for (const s of [...tcash, ...zcash, ...nheqminer]) {
            assert.strictEqual(s.header.length, 140);
            assert.strictEqual(s.solution.length, 1344);
        }
        assert.ok(tcash.length && zcash.length && nheqminer.length);
    });

    it('accepts TcashPoW solutions only under TcashPoW', function () {
        for (const s of [...tcash, ...nheqminer]) {
            assert.strictEqual(ev.verify(s.header, s.solution, 'TcashPoW', 200, 9), true);
            assert.strictEqual(ev.verify(s.header, s.solution, 'ZcashPoW', 200, 9), false);
        }
    });

    it('rejects a stock Zcash miner\'s solution under TcashPoW', function () {
        for (const s of zcash) {
            assert.strictEqual(ev.verify(s.header, s.solution, 'ZcashPoW', 200, 9), true);
            assert.strictEqual(ev.verify(s.header, s.solution, 'TcashPoW', 200, 9), false);
        }
    });

    it('rejects a TcashPoW solution for a different header', function () {
        const s = tcash[0];
        const header = Buffer.from(s.header);
        header[139] ^= 1; // last nonce byte
        assert.strictEqual(ev.verify(header, s.solution, 'TcashPoW', 200, 9), false);
        assert.strictEqual(ev.verify(s.header.subarray(0, 139), s.solution, 'TcashPoW', 200, 9), false);
    });

    it('refuses a personalization that is not exactly 8 bytes', function () {
        const s = tcash[0];
        for (const p of ['', 'Tcash', 'TcashPo', 'TcashPoW1', 'TcashPoé']) {
            assert.throws(() => ev.verify(s.header, s.solution, p, 200, 9), RangeError, p);
        }
    });

    it('refuses missing or malformed arguments and unsupported parameters', function () {
        const s = tcash[0];
        assert.throws(() => ev.verify(s.header, s.solution), TypeError);
        assert.throws(() => ev.verify(s.header, s.solution, 'TcashPoW', 200), TypeError);
        assert.throws(() => ev.verify(s.header, s.solution, 'TcashPoW', '200', 9), TypeError);
        assert.throws(() => ev.verify('x', s.solution, 'TcashPoW', 200, 9), TypeError);
        assert.throws(() => ev.verify(s.header, s.solution, 'TcashPoW', 210, 9), RangeError);
    });
});
