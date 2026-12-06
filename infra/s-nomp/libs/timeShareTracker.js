// PPLNT time-share tracking for the master process, moved out of init.js (TCASH, CHANGES POOL-5,
// audit FC-04). Upstream kept the per-worker start times in an array and indexed it by worker
// name without the coin (`_lastStartTimes[workerAddress] = now`): a miner named `length` who
// came back after 15 minutes ran `[].length = Date.now()`, a RangeError that killed the master
// and every pool worker with it. Both maps are now keyed by coin, then worker, in prototype-free
// objects, so no worker name can reach a built-in property.

function roundTo(n, digits) {
    if (digits === undefined) {
        digits = 0;
    }
    var multiplicator = Math.pow(10, digits);
    n = parseFloat((n * multiplicator).toFixed(11));
    var test = (Math.round(n) / multiplicator);
    return +(test.toFixed(digits));
}

/**
 * options:
 *  - poolConfigs: {coin: {poolId}}
 *  - logger: s-nomp logger (debug, error)
 *  - redisMulti(commands, callback): runs a Redis MULTI
 *  - now(): milliseconds (default Date.now)
 */
module.exports = function TimeShareTracker(options) {
    var now = options.now || Date.now;
    var logger = options.logger;
    var lastShareTimes = Object.create(null);
    var lastStartTimes = Object.create(null);

    function forCoin(map, coin) {
        if (!map[coin]) map[coin] = Object.create(null);
        return map[coin];
    }

    this.handle = function (msg) {
        if (msg.isValidShare && !msg.isValidBlock) {
            var time = now();
            var workerAddress = String(msg.data.worker).split('.')[0];
            var shareTimes = forCoin(lastShareTimes, msg.coin);
            var startTimes = forCoin(lastStartTimes, msg.coin);

            // did they just join in this round?
            if (!shareTimes[workerAddress] || !startTimes[workerAddress]) {
                shareTimes[workerAddress] = time;
                startTimes[workerAddress] = time;
                logger.debug('PPLNT', msg.coin, 'Thread ' + msg.thread, workerAddress + ' joined.');
            }
            var lastShareTime = shareTimes[workerAddress];

            // if its been less than 15 minutes since last share was submitted
            var timeChangeSec = roundTo(Math.max(time - lastShareTime, 0) / 1000, 4);
            if (timeChangeSec < 900) {
                // loyal miner keeps mining :)
                options.redisMulti([['hincrbyfloat', msg.coin + ':shares:timesCurrent',
                    workerAddress + '.' + options.poolConfigs[msg.coin].poolId, timeChangeSec]],
                function (err) {
                    if (err)
                        logger.error('PPLNT', msg.coin, 'Thread ' + msg.thread,
                            'Error with time share processor call to redis ' + JSON.stringify(err));
                });
            } else {
                // they just re-joined the pool
                startTimes[workerAddress] = time;
                logger.debug('PPLNT', msg.coin, 'Thread ' + msg.thread, workerAddress + ' re-joined.');
            }

            // track last time share
            shareTimes[workerAddress] = time;
        }
        if (msg.isValidBlock) {
            // reset pplnt share times for next round
            lastShareTimes[msg.coin] = Object.create(null);
            lastStartTimes[msg.coin] = Object.create(null);
        }
    };

    // For tests.
    this.startTime = function (coin, worker) {
        return lastStartTimes[coin] && lastStartTimes[coin][worker];
    };
};
