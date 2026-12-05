var ev = require('equihashverify');
var util = require('./util.js');

// Zcash mainnet: 2^243 - 1
var diff1 = global.diff1 = 0x0007ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff;
// Zcash testnet: 2^251 - 1
//var diff1 = global.diff1 = 0x07ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff;

// Returns the coin's Equihash (N, K, personalization), or throws if the coin config doesn't set
// all three. The personalization must be exactly 8 bytes (e.g. "TcashPoW").
function equihashParameters(coinOptions) {
    const parameters = coinOptions && coinOptions.parameters
    const where = 'coin "' + (coinOptions && coinOptions.name) + '"'
    if (!parameters) {
        throw new Error(where + ': equihash needs "parameters": {"N": .., "K": .., "personalization": ".."} ' +
            '(TCASH: {"N": 200, "K": 9, "personalization": "TcashPoW"})')
    }
    const {N, K, personalization} = parameters
    if (!Number.isInteger(N) || !Number.isInteger(K)) {
        throw new Error(where + ': parameters.N and parameters.K must be integers')
    }
    if (typeof personalization !== 'string' || Buffer.byteLength(personalization) !== 8) {
        throw new Error(where + ': parameters.personalization must be an 8-byte string, got ' +
            JSON.stringify(personalization))
    }
    return {N, K, personalization}
}

var algos = module.exports = global.algos = {
    sha256: {
        //Uncomment diff if you want to use hardcoded truncated diff
        //diff: '00000000ffff0000000000000000000000000000000000000000000000000000',
        hash: function(){
            return function(){
                return util.sha256d.apply(this, arguments);
            }
        }
    },
    'equihash': {
        multiplier: 1,
        // Zcash mainnet: 2^243 - 1
        diff: parseInt('0x0007ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff'),
        // Zcash testnet: 2^251 - 1
        //diff: parseInt('0x07ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff'),
        hash: function(coinOptions) {
            // TCASH (CHANGES TB14f): no default personalization. Stratum carries none (ZIP 301),
            // so a pool that silently fell back to "ZcashPoW" would accept only Zcash work and
            // reject every TCASH share. The coin config must name it ("TcashPoW" for TCASH).
            let {N, K, personalization} = equihashParameters(coinOptions)

            return function() {
                return ev.verify.apply(
                    this,
                    [
                        arguments[0],
                        arguments[1],
                        personalization,
                        N,
                        K
                    ]
                )
            }
        }
    }
};

for (var algo in algos){
    if (!algos[algo].multiplier)
        algos[algo].multiplier = 1;
}

// Not enumerable: callers iterate `algos` to list algorithm names.
Object.defineProperty(module.exports, 'equihashParameters', {value: equihashParameters});
