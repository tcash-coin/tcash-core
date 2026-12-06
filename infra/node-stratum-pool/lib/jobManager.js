var events = require('events');
var crypto = require('crypto');

var bignum = require('bignum');

var util = require('./util.js');
var blockTemplate = require('./blockTemplate.js');

const MAX_VALID_JOBS = 32;

const EH_PARAMS_MAP = {
    // Zcash Regtest: a 36-byte solution plus its 1-byte CompactSize prefix is 37 bytes, so 74 hex
    // characters, of which the first 2 are the prefix.
    "48_5": {
        SOLUTION_LENGTH: 74,
        SOLUTION_SLICE: 2,
    },
    "125_4": {
        SOLUTION_LENGTH: 106,
        SOLUTION_SLICE: 2,
    },
    "144_5": {
        SOLUTION_LENGTH: 202,
        SOLUTION_SLICE: 2,
    },
    "192_7": {
        SOLUTION_LENGTH: 806,
        SOLUTION_SLICE: 6,
    },
    "200_9": {
        SOLUTION_LENGTH: 2694,
        SOLUTION_SLICE: 6,
    }
}

//Unique extranonce per subscriber
var ExtraNonceCounter = function (configInstanceId) {
    var instanceId = configInstanceId || crypto.randomBytes(4).readUInt32LE(0);
    var counter = instanceId << 27;
    this.next = function () {
        var extraNonce = util.packUInt32BE(Math.abs(counter++));
        return extraNonce.toString('hex');
    };
    this.size = 4; //bytes
};

//Unique job per new block template
var JobCounter = function () {
    var counter = 0x0000cccc;

    this.next = function () {
        counter++;
        if (counter % 0xffffffffff === 0)
            counter = 1;
        return this.cur();
    };

    this.cur = function () {
        return counter.toString(16);
    };
};
// The Bitcoin CompactSize encoding of n, as hex (TCASH, CHANGES POOL-3).
function compactSizeHex(n) {
    if (n < 253) return util.packUInt16LE(n).toString('hex').slice(0, 2);
    if (n <= 0xffff) return 'fd' + util.packUInt16LE(n).toString('hex');
    return 'fe' + util.packUInt32LE(n).toString('hex');
}

function isHexString(s) {
    var check = String(s).toLowerCase();
    if(check.length % 2) {
        return false;
    }
    for (i = 0; i < check.length; i=i+2) {
        var c = check[i] + check[i+1];
        if (!isHex(c))
            return false;
    }
    return true;
}
function isHex(c) {
    var a = parseInt(c,16);
    var b = a.toString(16).toLowerCase();
    if(b.length % 2) {
        b = '0' + b;
    }
    if (b !== c) {
        return false;
    }
    return true;
}

/**
 * Emits:
 * - newBlock(blockTemplate) - When a new block (previously unknown to the JobManager) is added, use this event to broadcast new jobs
 * - share(shareData, blockHex) - When a worker submits a share. It will have blockHex if a block was found
 **/
var JobManager = module.exports = function JobManager(options) {


    //private members

    var _this = this;
    var jobCounter = new JobCounter();
    var validJobIds = [];
    var submitsForParent = new Set();

    var shareMultiplier = algos[options.coin.algorithm].multiplier;

    //public members

    this.extraNonceCounter = new ExtraNonceCounter(options.instanceId);

    this.currentJob;
    this.validJobs = {};

    var hashDigest = algos[options.coin.algorithm].hash(options.coin);
    if (options.coin.algorithm === 'equihash') {
        var ehParams = algos.equihashParameters(options.coin);
        if (!EH_PARAMS_MAP[ehParams.N + '_' + ehParams.K])
            throw new Error('Unsupported Equihash parameters (' + ehParams.N + ', ' + ehParams.K + ')');
    }



    var blockHasher = (function () {
        switch (options.coin.algorithm) {
            case 'sha1':
                return function (d) {
                    return util.reverseBuffer(util.sha256d(d));
                };
            default:
                return function (d) {
                    return util.reverseBuffer(util.sha256(d));
                };
        }
    })();

    // Returns true if a new or updated template was processed.
    this.processTemplate = async function (rpcData, refreshTime) {

        /* Block is new if A) its the first block we have seen so far or B) the blockhash is different and the
         block height is greater than the one we have */
        var isNewBlock = typeof(_this.currentJob) === 'undefined';
        if (!isNewBlock && _this.currentJob.rpcData.previousblockhash !== rpcData.previousblockhash) {
            isNewBlock = true;

            //If new block is outdated/out-of-sync than return
            if (rpcData.height < _this.currentJob.rpcData.height)
                return false;
        }

        if (!isNewBlock) {
            var current = _this.currentJob.rpcData;
            var roots = rpcData.defaultroots || {};
            var currentRoots = current.defaultroots || {};
            var sameTransactions = rpcData.transactions.length === current.transactions.length &&
                rpcData.transactions.every(function (tx, index) {
                    var previous = current.transactions[index];
                    return (tx.txid || tx.hash) === (previous.txid || previous.hash) &&
                        tx.data === previous.data;
                });
            if (sameTransactions &&
                (!refreshTime || rpcData.curtime <= current.curtime) &&
                rpcData.version === current.version &&
                rpcData.bits === current.bits &&
                rpcData.target === current.target &&
                rpcData.coinbasetxn.data === current.coinbasetxn.data &&
                rpcData.coinbasetxn.hash === current.coinbasetxn.hash &&
                roots.merkleroot === currentRoots.merkleroot &&
                roots.blockcommitmentshash === currentRoots.blockcommitmentshash &&
                rpcData.blockcommitmentshash === current.blockcommitmentshash &&
                rpcData.finalsaplingroothash === current.finalsaplingroothash)
                return false;

        }


        var tmpBlockTemplate = new blockTemplate(
            jobCounter.next(),
            rpcData,
            options.coin,
            options.daemon
        );
        if (rpcData.version == 3 && (options.coin.symbol == "zen" || options.coin.symbol == "zent")) {
            await tmpBlockTemplate.calculateTrees();
        }

        this.currentJob = tmpBlockTemplate;

        if (isNewBlock) {
            this.validJobs = {};
            validJobIds = [];
            // TCASH (CHANGES POOL-4): duplicates are tracked per previous block, across its jobs.
            submitsForParent = new Set();
        }
        this.validJobs[tmpBlockTemplate.jobId] = tmpBlockTemplate;
        validJobIds.push(tmpBlockTemplate.jobId);
        if (validJobIds.length > MAX_VALID_JOBS)
            delete this.validJobs[validJobIds.shift()];
        _this.emit(isNewBlock ? 'newBlock' : 'updatedBlock', tmpBlockTemplate);

        return true;

    };

    this.processShare = function (jobId, previousDifficulty, difficulty, extraNonce1, extraNonce2, nTime, nonce, ipAddress, port, workerName, soln) {
        var shareError = function (error) {
            _this.emit('share', {
                job: jobId,
                ip: ipAddress,
                worker: workerName,
                difficulty: difficulty,
                error: error[1]
            });
            return {error: error, result: null};
        };

        //console.log('processShare ck1: ', jobId, previousDifficulty, difficulty, extraNonce1, extraNonce2, nTime, nonce, ipAddress, port, workerName, soln)

        var submitTime = Date.now() / 1000 | 0;

        var job = this.validJobs[jobId];

        if (typeof job === 'undefined' || job.jobId != jobId) {
            // console.log('job not found');
            return shareError([21, 'job not found']);
        }

        if (nTime.length !== 8) {
            // console.log('incorrect size of ntime');
            return shareError([20, 'incorrect size of ntime']);
        }

        let nTimeInt = parseInt(nTime.substr(6, 2) + nTime.substr(4, 2) + nTime.substr(2, 2) + nTime.substr(0, 2), 16)

        if (Number.isNaN(nTimeInt)) {
            // console.log('Invalid nTime: ', nTimeInt, nTime)
            return shareError([20, 'invalid ntime'])
        }

        // TCASH (CHANGES POOL-4, audit FC-23): also never later than the template's maxtime.
        var maxTime = submitTime + 7200;
        if (typeof job.rpcData.maxtime === 'number') maxTime = Math.min(maxTime, job.rpcData.maxtime);
        if (nTimeInt < job.rpcData.curtime || nTimeInt > maxTime) {
            // console.log('ntime out of range !(', submitTime + 7200, '<', nTimeInt, '<', job.rpcData.curtime, ') original: ', nTime)
            return shareError([20, 'ntime out of range'])
        }

        // console.log(
        //     'ntime', nTime,
        //     'buffered', util.reverseBuffer(new Buffer(nTime, 'hex')),
        //     'inted', parseInt(util.reverseBuffer(new Buffer(nTime, 'hex')).toString('hex'), 16),
        //     'nTimeInt', nTimeInt,
        //     '(', submitTime + 7200, '<', nTimeInt, '<', job.rpcData.curtime, ')'
        // )

        //console.log('processShare ck3')

        if (nonce.length !== 64) {
            // console.log('incorrect size of nonce');
            return shareError([20, 'incorrect size of nonce']);
        }

        /**
         * TODO: This is currently accounting only for equihash. make it smarter.
         */
        // TCASH (CHANGES TB14f): parameters were checked when the JobManager was created.
        let {N, K} = algos.equihashParameters(options.coin)
        let expectedLength = EH_PARAMS_MAP[`${N}_${K}`].SOLUTION_LENGTH
        let solutionSlice = EH_PARAMS_MAP[`${N}_${K}`].SOLUTION_SLICE

        if (soln.length !== expectedLength) {
            // console.log('Error: Incorrect size of solution (' + soln.length + '), expected ' + expectedLength);
            return shareError([20, 'Error: Incorrect size of solution (' + soln.length + '), expected ' + expectedLength]);
        }

        // TCASH (CHANGES POOL-3, audit FC-03): the solution must be hex and start with the one
        // CompactSize length prefix for (N, K). Upstream checked only its length, and the share
        // hash covers the whole solution: a miner could resubmit one solved puzzle under other
        // 6-digit prefixes (or a non-hex one) and be credited each time.
        if (!/^[0-9a-fA-F]*$/.test(soln)) {
            return shareError([20, 'invalid hex in solution']);
        }
        if (soln.slice(0, solutionSlice).toLowerCase() !== compactSizeHex((expectedLength - solutionSlice) / 2)) {
            return shareError([20, 'invalid solution length prefix']);
        }
        soln = soln.toLowerCase();
        if (!/^[0-9a-fA-F]{8}$/.test(nTime) || !/^[0-9a-fA-F]{64}$/.test(nonce)) {
            return shareError([20, 'invalid hex in ntime or nonce']);
        }
        nTime = nTime.toLowerCase();
        nonce = nonce.toLowerCase();

        if (!isHexString(extraNonce2)) {
            // console.log('invalid hex in extraNonce2');
            return shareError([20, 'invalid hex in extraNonce2']);
        }

        // TCASH (CHANGES POOL-4, audit FC-23): upstream kept duplicates per job, and a new job
        // for the same block comes every 55 s (up to 32 stay valid), so a miner who set nTime
        // ahead could submit one solution once per job. Duplicates are now kept per previous
        // block, keyed on nonce, nTime and solution (all canonical lower-case hex, POOL-3).
        var submission = nonce + nTime + soln;
        if (submitsForParent.has(submission)) {
            return shareError([22, 'duplicate share']);
        }
        submitsForParent.add(submission);

        //console.log('processShare ck5')


        var headerBuffer = job.serializeHeader(nTime, nonce); // 144 bytes (doesn't contain soln)
        var headerSolnBuffer = new Buffer.concat([headerBuffer, new Buffer(soln, 'hex')]);
        var headerHash;

        //console.log('processShare ck6')

        headerHash = util.sha256d(headerSolnBuffer);

        //console.log('processShare ck7')

        var headerBigNum = bignum.fromBuffer(headerHash, {endian: 'little', size: 32});

        var blockHashInvalid;
        var blockHash;
        var blockHex;

        var shareDiff = diff1 / headerBigNum.toNumber() * shareMultiplier;
        var blockDiffAdjusted = job.difficulty * shareMultiplier;

        //console.log('processShare ck8')

        // check if valid solution
        if (hashDigest(headerBuffer, new Buffer(soln.slice(solutionSlice), 'hex')) !== true) {
            //console.log('invalid solution');
            return shareError([20, 'invalid solution']);
        }

        //check if block candidate
        if (headerBigNum.le(job.target)) {
            //console.log('begin serialization');
            blockHex = job.serializeBlock(headerBuffer, new Buffer(soln, 'hex')).toString('hex');
            blockHash = util.reverseBuffer(headerHash).toString('hex');
            //console.log('end serialization');
        } else {
            //console.log('low difficulty share');
            if (options.emitInvalidBlockHashes)
                blockHashInvalid = util.reverseBuffer(util.sha256d(headerSolnBuffer)).toString('hex');

            //Check if share didn't reached the miner's difficulty)
            if (shareDiff / difficulty < 0.99) {

                //Check if share matched a previous difficulty from before a vardiff retarget
                if (previousDifficulty && shareDiff >= previousDifficulty) {
                    difficulty = previousDifficulty;
                }
                else {
                    return shareError([23, 'low difficulty share of ' + shareDiff]);
                }

            }
        }

        /*
        console.log('validSoln: ' + hashDigest(headerBuffer, new Buffer(soln.slice(6), 'hex')));
        console.log('job: ' + jobId);
        console.log('ip: ' + ipAddress);
        console.log('port: ' + port);
        console.log('worker: ' + workerName);
        console.log('height: ' + job.rpcData.height);
        console.log('blockReward: ' + job.rpcData.reward);
        console.log('difficulty: ' + difficulty);
        console.log('shareDiff: ' + shareDiff.toFixed(8));
        console.log('blockDiff: ' + blockDiffAdjusted);
        console.log('blockDiffActual: ' + job.difficulty);
        console.log('blockHash: ' + blockHash);
        console.log('blockHashInvalid: ' + blockHashInvalid);
        */

        _this.emit('share', {
            job: jobId,
            ip: ipAddress,
            port: port,
            worker: workerName,
            height: job.rpcData.height,
            blockReward: job.rpcData.reward,
            difficulty: difficulty,
            shareDiff: shareDiff.toFixed(8),
            blockDiff: blockDiffAdjusted,
            blockDiffActual: job.difficulty,
            blockHash: blockHash,
            blockHashInvalid: blockHashInvalid
        }, blockHex);

        return {result: true, error: null, blockHash: blockHash};
    };
};
JobManager.prototype.__proto__ = events.EventEmitter.prototype;
