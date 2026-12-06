var BigNum = require('bignum');
var net = require('net');
var events = require('events');
var tls = require('tls');
var fs = require('fs');

var util = require('./util.js');

var TLSoptions;

var SubscriptionCounter = function(poolId) {
    var count = 0;

    var padding = 'deadbeefcafebabe'
    padding = padding.substring(0, padding.length - poolId.length) + poolId

    return {
        next: function(){
            count++;
            if (Number.MAX_VALUE === count) count = 0;
            return padding + util.packInt64LE(count).toString('hex');
        }
    };
};


/**
 * Defining each client that connects to the stratum server.
 * Emits:
 *  - subscription(obj, cback(error, extraNonce1, extraNonce2Size))
 *  - submit(data(name, jobID, extraNonce2, ntime, nonce))
**/
var StratumClient = function(options){
    var pendingDifficulty = null;
    //private members
    this.socket = options.socket;
    this.remoteAddress = options.socket.remoteAddress;
    var banning = options.banning;
    var _this = this;
    this.lastActivity = Date.now();
    this.shares = {valid: 0, invalid: 0};


    // TCASH (CHANGES POOL-6, audit FC-24): the counters are per IP address (the server's
    // `sharesFor`), not per connection, so reconnecting doesn't reset them. Upstream's reset also
    // replaced `this.shares` on the wrong object, so the counters never reset.
    var considerBan = (!banning || !banning.enabled) ? function(){ return false } : function(shareValid){
        var shares = options.sharesFor ? options.sharesFor(_this.remoteAddress) : _this.shares;
        if (shareValid === true) shares.valid++;
        else shares.invalid++;
        var totalShares = shares.valid + shares.invalid;
        if (totalShares >= banning.checkThreshold){
            var percentBad = (shares.invalid / totalShares) * 100;
            if (percentBad < banning.invalidPercent){ //reset shares
                shares.valid = 0;
                shares.invalid = 0;
            }
            else {
                _this.emit('triggerBan', shares.invalid + ' out of the last ' + totalShares + ' shares were invalid');
                shares.valid = 0;
                shares.invalid = 0;
                _this.socket.destroy();
                return true;
            }
        }
        return false;
    };

    this.init = function init(){
        setupSocket();
    };

    // TCASH (CHANGES POOL-1, audit FC-02): stratum parameters come from anyone who can reach the
    // port. Each method's parameters are checked for type and size before they are used, and a
    // bad request gets an error reply instead of throwing inside the socket handler (which
    // killed the pool worker and dropped every miner).
    var MAX_PARAM_LENGTH = 4096;
    var MAX_WORKER_NAME_LENGTH = options.maxWorkerNameLength || 128;

    function isBoundedString(value, maxLength){
        return typeof value === 'string' && value.length <= maxLength;
    }

    function validParams(message){
        var params = message.params;
        switch(message.method){
            case 'mining.authorize':
                return Array.isArray(params) && params.length >= 1 &&
                    isBoundedString(params[0], MAX_WORKER_NAME_LENGTH) &&
                    getSafeString(params[0]).length > 0 &&
                    (params.length < 2 || params[1] === null || isBoundedString(params[1], 256));
            case 'mining.submit':
                if (!Array.isArray(params) || params.length < 5) return false;
                for (var i = 0; i < 5; i++){
                    if (!isBoundedString(params[i], MAX_PARAM_LENGTH)) return false;
                }
                return isBoundedString(params[0], MAX_WORKER_NAME_LENGTH);
            default:
                return true;
        }
    }

    function handleMessage(message){
        if (message === null || typeof message !== 'object' || Array.isArray(message) ||
            typeof message.method !== 'string'){
            _this.emit('malformedMessage', JSON.stringify(message));
            return;
        }
        if (!validParams(message)){
            sendJson({
                id    : message.id === undefined ? null : message.id,
                result: null,
                error : [20, 'invalid parameters', null]
            });
            if (message.method === 'mining.submit') considerBan(false);
            return;
        }
        switch(message.method){
            case 'mining.subscribe':
                handleSubscribe(message);
                break;
            case 'mining.authorize':
                handleAuthorize(message);
                break;
            case 'mining.submit':
                _this.lastActivity = Date.now();
                handleSubmit(message);
                break;
            case 'mining.get_transactions':
                sendJson({
                    id     : null,
                    result : [],
                    error  : true
                });
                break;
            case 'mining.extranonce.subscribe':
                sendJson({
                    id: message.id,
                    result: false,
                    error: [20, "Not supported.", null]
                });
                break;
            default:
                _this.emit('unknownStratumMethod', message);
                break;
        }
    }

    function handleSubscribe(message){
        if (!_this.authorized) {
            _this.requestedSubscriptionBeforeAuth = true;
        }

        _this.emit('subscription',
            {},
            function(error, extraNonce1, extraNonce1){
                if (error){
                    sendJson({
                        id: message.id,
                        result: null,
                        error
                    });
                    return;
                }
                _this.extraNonce1 = extraNonce1;

                sendJson({
                    id: message.id,
                    result: [
                        null, //sessionId
                        extraNonce1
                    ],
                    error: null
                });
            });
    }

    function getSafeString(s) {
        return s.toString().replace(/[^a-zA-Z0-9.]+/g, '');
    }

    function getSafeWorkerString(raw) {
        var s = getSafeString(raw).split(".");
        var addr = s[0];
        var wname = "noname";
        if (s.length > 1)
            wname = s[1];
        return addr+"."+wname;
    }

    function handleAuthorize(message) {

        _this.workerName = getSafeWorkerString(message.params[0]);
        _this.workerPass = message.params[1];

        var addr = _this.workerName.split(".")[0];

        options.authorizeFn(_this.remoteAddress, options.socket.localPort, addr, _this.workerPass, function(result) {
            _this.authorized = (!result.error && result.authorized);
            if (_this.authorized && handshakeTimer) {
                clearTimeout(handshakeTimer);
                handshakeTimer = null;
            }

            sendJson({
                id     : message.id,
                result : _this.authorized,
                error  : result.error
            });

            // If the authorizer wants us to close the socket lets do it.
            if (result.disconnect === true) {
                options.socket.destroy();
            }
        });
    }

    function handleSubmit(message){
        //console.log('share submitted: ', _this.workerName, message.params[1], message.params[2], message.params[3], message.params[4], _this.extraNonce1 + message.params[3])
        // TCASH (CHANGES POOL-6, audit FC-24): only an authorized connection may submit
        // (upstream let a never-authorized client submit under any name it sent).
        if (_this.authorized !== true){
            //console.log('not authorized')
            sendJson({
                id    : message.id,
                result: null,
                error : [24, 'unauthorized worker', null]
            });
            considerBan(false);
            return;
        }
        if (!_this.extraNonce1){
            //console.log("not subscribed")
            sendJson({
                id    : message.id,
                result: null,
                error : [25, "not subscribed", null]
            });
            considerBan(false);
            return;
        }
        _this.emit('submit',
            {
                name        : _this.workerName,//message.params[0],
                jobId       : message.params[1],
                nTime       : message.params[2],
                extraNonce2 : message.params[3],
                soln        : message.params[4],
                nonce       : _this.extraNonce1 + message.params[3]
            },
            // lie to Claymore miner due to unauthorized devfee submissions
            function(error, result){
                if (!considerBan(result)){
                    sendJson({
                        id: message.id,
                        result: error ? false : true,
                        error
                    });
                }
            }
        );

    }

    function sendJson(){
        var response = '';
        for (var i = 0; i < arguments.length; i++){
            response += JSON.stringify(arguments[i]) + '\n';
        }
        options.socket.write(response);
    }

    // TCASH (CHANGES POOL-6, audit FC-24): a connection that hasn't authorized within
    // `handshakeTimeout` seconds (default 30) is closed, so idle sockets can't pile up.
    var handshakeTimer = null;

    function setupSocket(){
        var socket = options.socket;
        var dataBuffer = '';
        socket.setEncoding('utf8');
        var handshakeSeconds = options.handshakeTimeout === undefined ? 30 : options.handshakeTimeout;
        if (handshakeSeconds > 0){
            handshakeTimer = setTimeout(function(){
                handshakeTimer = null;
                if (_this.authorized !== true){
                    _this.emit('handshakeTimeout');
                    socket.destroy();
                }
            }, handshakeSeconds * 1000);
            if (handshakeTimer && handshakeTimer.unref) handshakeTimer.unref();
        }

        if (options.tcpProxyProtocol === true) {
            socket.once('data', function (d) {
                if (d.indexOf('PROXY') === 0) {
                    _this.remoteAddress = d.split(' ')[2];
                }
                else{
                    _this.emit('tcpProxyError', d);
                }
                _this.emit('checkBan');
            });
        }
        else{
            _this.emit('checkBan');
        }
        socket.on('data', function(d){
            dataBuffer += d;
            if (new Buffer.byteLength(dataBuffer, 'utf8') > 10240){ //10KB
                dataBuffer = '';
                _this.emit('socketFlooded');
                socket.destroy();
                return;
            }
            if (dataBuffer.indexOf('\n') !== -1){
                var messages = dataBuffer.split('\n');
                var incomplete = dataBuffer.slice(-1) === '\n' ? '' : messages.pop();
                messages.forEach(function(message){
                    if (message.length < 1) return;
                    var messageJson;
                    try {
                        messageJson = JSON.parse(message);
                    } catch(e) {
                        if (options.tcpProxyProtocol !== true || d.indexOf('PROXY') !== 0){
                            _this.emit('malformedMessage', message);
                            socket.destroy();
                        }

                        return;
                    }
                    if (messageJson) {
                        try {
                            handleMessage(messageJson);
                        } catch (e) {
                            // TCASH (CHANGES POOL-1): a request that still throws drops only
                            // this connection, not the worker.
                            _this.emit('clientError', e);
                            socket.destroy();
                        }
                    }
                });
                dataBuffer = incomplete;
            }
        });
        socket.on('close', function() {
            if (handshakeTimer){
                clearTimeout(handshakeTimer);
                handshakeTimer = null;
            }
            _this.emit('socketDisconnect');
        });
        socket.on('error', function(err){
            if (err.code !== 'ECONNRESET')
                _this.emit('socketError', err);
        });
    }


    this.getLabel = function(){
        return (_this.workerName || '(unauthorized)') + ' [' + _this.remoteAddress + ']';
    };

    this.enqueueNextDifficulty = function(requestedNewDifficulty) {
        pendingDifficulty = requestedNewDifficulty;
        return true;
    };

    //public members

    /**
     * IF the given difficulty is valid and new it'll send it to the client.
     * returns boolean
     **/
    this.sendDifficulty = function(difficulty){
        if (difficulty === this.difficulty)
            return false;
        _this.previousDifficulty = _this.difficulty;
        _this.difficulty = difficulty;

        //powLimit * difficulty
        var powLimit = algos.equihash.diff; // TODO: Get algos object from argument
        var adjPow = powLimit / difficulty;
        if ((64 - adjPow.toString(16).length) === 0) {
            var zeroPad = '';
        }
        else {
            var zeroPad = '0';
            zeroPad = zeroPad.repeat((64 - (adjPow.toString(16).length)));
        }
        var target = (zeroPad + adjPow.toString(16)).substr(0,64);


        sendJson({
            id    : null,
            method: "mining.set_target",
            params: [target]
        });
        return true;
    };

    this.sendMiningJob = function(jobParams){

        var lastActivityAgo = Date.now() - _this.lastActivity;
        if (lastActivityAgo > options.connectionTimeout * 1000){
            _this.socket.destroy();
            return;
        }

        if (pendingDifficulty !== null){
            var result = _this.sendDifficulty(pendingDifficulty);
            pendingDifficulty = null;
            if (result) {
                _this.emit('difficultyChanged', _this.difficulty);
            }
        }

        sendJson({
            id    : null,
            method: "mining.notify",
            params: jobParams
        });

    };

    this.manuallyAuthClient = function (username, password) {
        handleAuthorize({id: 1, params: [username, password]}, false /*do not reply to miner*/);
    };

    this.manuallySetValues = function (otherClient) {
        _this.extraNonce1        = otherClient.extraNonce1;
        _this.previousDifficulty = otherClient.previousDifficulty;
        _this.difficulty         = otherClient.difficulty;
    };
};
StratumClient.prototype.__proto__ = events.EventEmitter.prototype;




/**
 * The actual stratum server.
 * It emits the following Events:
 *   - 'client.connected'(StratumClientInstance) - when a new miner connects
 *   - 'client.disconnected'(StratumClientInstance) - when a miner disconnects. Be aware that the socket cannot be used anymore.
 *   - 'started' - when the server is up and running
 **/
var StratumServer = exports.Server = function StratumServer(options, authorizeFn){

    //private members

    //ports, connectionTimeout, jobRebroadcastTimeout, banning, haproxy, authorizeFn

    var bannedMS = options.banning ? options.banning.time * 1000 : null;

    var _this = this;
    var stratumClients = {};
    var subscriptionCounter = SubscriptionCounter(options.poolId || '');
    var rebroadcastTimeout;
    var bannedIPs = {};

    // TCASH (CHANGES POOL-6, audit FC-24, external review M13): connection caps and per-IP state.
    // `maxConnections` (default 10000) caps this process's stratum connections and
    // `maxConnectionsPerIP` (default 64) each address's; 0 turns a cap off. Behind a PROXY-protocol
    // load balancer (`tcpProxyProtocol`) every socket comes from the proxy, so the per-IP cap is
    // not applied there.
    var maxConnections = options.maxConnections === undefined ? 10000 : options.maxConnections;
    var maxConnectionsPerIP = options.maxConnectionsPerIP === undefined ? 64 : options.maxConnectionsPerIP;
    var connectionCount = 0;
    var ipStates = Object.create(null);
    function ipState(ip) {
        var key = String(ip);
        if (!ipStates[key]) ipStates[key] = {connections: 0, shares: {valid: 0, invalid: 0}, lastSeen: Date.now()};
        ipStates[key].lastSeen = Date.now();
        return ipStates[key];
    }
    // Forget the counters of addresses with no connection for 10 minutes (or the ban time, if
    // longer); swept at most once a minute, when a client connects.
    var lastForget = Date.now();
    function forgetIdleIPs() {
        if (Date.now() - lastForget < 60 * 1000) return;
        lastForget = Date.now();
        var idle = Math.max(600, options.banning && options.banning.time || 0) * 1000;
        for (var address in ipStates) {
            var state = ipStates[address];
            if (state.connections <= 0 && Date.now() - state.lastSeen > idle)
                delete ipStates[address];
        }
    }
    this.getConnectionCounts = function () {
        var perIP = {};
        for (var ip in ipStates) if (ipStates[ip].connections > 0) perIP[ip] = ipStates[ip].connections;
        return {total: connectionCount, perIP: perIP};
    };


    function checkBan(client) {
        if (options.banning && options.banning.enabled) {
            if (options.banning.banned && options.banning.banned.includes(client.remoteAddress)) {
                client.socket.destroy();
                client.emit('kickedBannedIP', 9999999);
                return
            }

            if (client.remoteAddress in bannedIPs) {
                var bannedTime = bannedIPs[client.remoteAddress];
                var bannedTimeAgo = Date.now() - bannedTime;
                var timeLeft = bannedMS - bannedTimeAgo;
                if (timeLeft > 0) {
                    client.socket.destroy();
                    client.emit('kickedBannedIP', timeLeft / 1000 | 0);
                } else {
                    delete bannedIPs[client.remoteAddress];
                    client.emit('forgaveBannedIP');
                }
            }
        }
    }

    this.handleNewClient = function (socket){

        var ip = socket.remoteAddress;
        forgetIdleIPs();
        if (maxConnections > 0 && connectionCount >= maxConnections) {
            _this.emit('connectionLimit', ip, 'the pool has ' + connectionCount + ' connections (maxConnections)');
            socket.destroy();
            return null;
        }
        if (maxConnectionsPerIP > 0 && options.tcpProxyProtocol !== true &&
            ipState(ip).connections >= maxConnectionsPerIP) {
            _this.emit('connectionLimit', ip, ip + ' has ' + ipState(ip).connections +
                ' connections (maxConnectionsPerIP)');
            socket.destroy();
            return null;
        }
        connectionCount++;
        var counted = ipState(ip);
        counted.connections++;
        socket.once('close', function () {
            connectionCount--;
            counted.connections--;
            counted.lastSeen = Date.now();
        });

        socket.setKeepAlive(true);
        var subscriptionId = subscriptionCounter.next();
        var client = new StratumClient(
            {
                subscriptionId: subscriptionId,
                authorizeFn: authorizeFn, //FIXME
                socket: socket,
                banning: options.banning,
                connectionTimeout: options.connectionTimeout,
                tcpProxyProtocol: options.tcpProxyProtocol,
                handshakeTimeout: options.handshakeTimeout,
                maxWorkerNameLength: options.maxWorkerNameLength,
                sharesFor: function (address) { return ipState(address).shares; }
            }
        );

        stratumClients[subscriptionId] = client;
        _this.emit('client.connected', client);
        client.on('socketDisconnect', function() {
            _this.removeStratumClientBySubId(subscriptionId);
            _this.emit('client.disconnected', client);
        }).on('checkBan', function(){
            checkBan(client);
        }).on('triggerBan', function(){
            _this.addBannedIP(client.remoteAddress);
            // TCASH (CHANGES POOL-6): the ban applies to the address's other connections too.
            for (var id in stratumClients) {
                if (stratumClients[id] !== client && stratumClients[id].remoteAddress === client.remoteAddress)
                    stratumClients[id].socket.destroy();
            }
        }).init();
        return subscriptionId;
    };


    this.broadcastMiningJobs = function(jobParams){
        for (var clientId in stratumClients) {
            var client = stratumClients[clientId];
            client.sendMiningJob(jobParams);
        }
        /* Some miners will consider the pool dead if it doesn't receive a job for around a minute.
           So every time we broadcast jobs, set a timeout to rebroadcast in X seconds unless cleared. */
        clearTimeout(rebroadcastTimeout);
        rebroadcastTimeout = setTimeout(function(){
            _this.emit('broadcastTimeout');
        }, options.jobRebroadcastTimeout * 1000);
    };



    (function init(){

        //Interval to look through bannedIPs for old bans and remove them in order to prevent a memory leak
        if (options.banning && options.banning.enabled){
            var banPurge = setInterval(function(){
                for (ip in bannedIPs){
                    var banTime = bannedIPs[ip];
                    // TCASH (CHANGES POOL-9, audit FC-33b): banning.time is in seconds.
                    if (Date.now() - banTime > options.banning.time * 1000)
                        delete bannedIPs[ip];
                }
            }, 1000 * options.banning.purgeInterval);
            // TCASH (CHANGES POOL-6): housekeeping doesn't keep the process alive.
            if (banPurge && banPurge.unref) banPurge.unref();
        }


        //SetupBroadcasting();

        if ((typeof(options.tlsOptions) !== 'undefined' && typeof(options.tlsOptions.enabled) !== 'undefined') && (options.tlsOptions.enabled === "true" || options.tlsOptions.enabled === true)) {
            TLSoptions = {
                key: fs.readFileSync(options.tlsOptions.serverKey),
                cert: fs.readFileSync(options.tlsOptions.serverCert),
                requireCert: true
            }
        }

        var serversStarted = 0;
        for (var port in options.ports) {
            if (options.ports[port].tls === false || options.ports[port].tls === "false") {
                net.createServer({allowHalfOpen: false}, function(socket) {
                    _this.handleNewClient(socket);
                }).listen(parseInt(port), function() {
                serversStarted++;
                if (serversStarted == Object.keys(options.ports).length)
                    _this.emit('started');
                });
            } else {
                tls.createServer(TLSoptions, function(socket) {
                    _this.handleNewClient(socket);
                }).listen(parseInt(port), function() {
                    serversStarted++;
                    if (serversStarted == Object.keys(options.ports).length)
                        _this.emit('started');
                });
            }
        }
    })();


    //public members

    this.addBannedIP = function(ipAddress){
        bannedIPs[ipAddress] = Date.now();
        /*for (var c in stratumClients){
            var client = stratumClients[c];
            if (client.remoteAddress === ipAddress){
                _this.emit('bootedBannedWorker');
            }
        }*/
    };

    this.getStratumClients = function () {
        return stratumClients;
    };

    this.removeStratumClientBySubId = function (subscriptionId) {
        delete stratumClients[subscriptionId];
    };

    this.manuallyAddStratumClient = function(clientObj) {
        var subId = _this.handleNewClient(clientObj.socket);
        if (subId != null) { // not banned!
            stratumClients[subId].manuallyAuthClient(clientObj.workerName, clientObj.workerPass);
            stratumClients[subId].manuallySetValues(clientObj);
        }
    };

};
StratumServer.prototype.__proto__ = events.EventEmitter.prototype;
