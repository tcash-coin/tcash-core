var http = require('http');
var fs = require('fs');
var cp = require('child_process');
var events = require('events');

var async = require('async');

/**
 * The daemon interface interacts with the coin daemon by using the rpc interface.
 * in order to make it work it needs, as constructor, an array of objects containing
 * - 'host'    : hostname where the coin lives
 * - 'port'    : port where the coin accepts rpc connections
 * - 'user'    : username of the coin for the rpc interface
 * - 'password': password for the rpc interface of the coin
 * TCASH (CHANGES POOL-11, audit FC-33h, external review M13): or, instead of a password in the
 * config, either of
 * - 'passwordFile': a file holding the password for 'user' (zebrad's `rpc_user` +
 *                   `rpc_password_file`; trailing newlines trimmed, as zebrad does)
 * - 'cookieFile'  : zebrad's RPC cookie file (`<cookie_dir>/.cookie`, `__cookie__:<secret>`)
 * Both are read for every request, so a cookie zebrad rewrites at its restart is picked up.
 **/

// Returns 'user:password' for an instance, or throws if a credentials file can't be used.
function rpcAuth(instance) {
    if (instance.cookieFile) {
        var cookie = fs.readFileSync(instance.cookieFile, 'utf8').replace(/[\r\n]+$/, '');
        var colon = cookie.indexOf(':');
        if (colon < 1 || colon === cookie.length - 1)
            throw new Error('RPC cookie file ' + instance.cookieFile + ' is not user:password');
        return cookie;
    }
    if (instance.passwordFile) {
        var password = fs.readFileSync(instance.passwordFile, 'utf8').replace(/[\r\n]+$/, '');
        if (!password)
            throw new Error('RPC password file ' + instance.passwordFile + ' is empty');
        return instance.user + ':' + password;
    }
    return instance.user + ':' + instance.password;
}

function DaemonInterface(daemons, logger) {

    //private members
    var _this = this;
    logger = logger || function (severity, message) {
            console.log(severity + ': ' + message);
        };


    var instances = (function () {
        for (var i = 0; i < daemons.length; i++)
            daemons[i]['index'] = i;
        return daemons;
    })();


    // TCASH (CHANGES POOL-2): a pool started before zebrad keeps trying until every daemon
    // answers, instead of waiting for an 'online' event that never comes (stratum stayed closed).
    this.onlineRetryInterval = 5000;

    function init() {
        isOnline(function (online) {
            if (online)
                _this.emit('online');
            else
                setTimeout(init, _this.onlineRetryInterval);
        });
    }

    function isOnline(callback) {
        cmd('getpeerinfo', [], function (results) {
            // TCASH (CHANGES POOL-2): upstream tested `results.error` (always undefined), so an
            // unreachable daemon counted as online.
            var allOnline = results.every(function (result) {
                return !result.error;
            });
            callback(allOnline);
            if (!allOnline)
                _this.emit('connectionFailed', results);
        });
    }


    /**
     * timeout in seconds
     */
    function performHttpRequest(instance, jsonData, callback, timeout, agent) {
        if (!timeout) {
            timeout = 60
        }

        var completed = false;
        function finish(error, result, data) {
            if (completed) return;
            completed = true;
            callback(error, result, data);
        }

        var auth;
        try {
            auth = rpcAuth(instance);
        } catch (e) {
            logger('error', 'Daemon instance ' + instance.index + ': ' + e.message);
            setImmediate(function () {
                finish({type: 'request error', message: e.message}, null);
            });
            return {abort: function () {}};
        }

        var options = {
            hostname: (typeof(instance.host) === 'undefined' ? '127.0.0.1' : instance.host),
            port: instance.port,
            method: 'POST',
            auth: auth,
            agent: agent,
            headers: {
                'Content-Length': Buffer.byteLength(jsonData),
                // Zebra refuses JSON-RPC requests without this header (TCASH, CHANGES TB14f).
                'Content-Type': 'application/json'
            }
        };

        var parseJson = function (res, data) {
            var dataJson;

            if (res.statusCode === 401 || res.statusCode === 403) {
                var message = 'Unauthorized RPC access - invalid RPC username or password';
                logger('error', message);
                finish({type: 'request error', message: message}, null);
                return;
            }

            try {
                dataJson = JSON.parse(data);
            }
            catch (e) {
                if (data.indexOf(':-nan') !== -1) {
                    data = data.replace(/:-nan,/g, ":0");
                    parseJson(res, data);
                    return;
                }
                logger('error', 'Could not parse rpc data from daemon instance  ' + instance.index
                    + '\nRequest Data: ' + jsonData
                    + '\nReponse Data: ' + data);
                finish({type: 'request error', message: e.message}, null);

            }
            if (dataJson) {
                finish(dataJson.error, dataJson, data);
            }
            else {
                finish({type: 'request error', message: 'Empty RPC response'}, null);
            }
        };

        var receivedResponse = false;
        var req = http.request(options, function (res) {
            receivedResponse = true;
            var data = '';
            res.setEncoding('utf8');
            res.on('data', function (chunk) {
                data += chunk;
            });
            res.on('aborted', function () {
                finish({type: 'request error', message: 'RPC response aborted'}, null);
            });
            res.on('error', function (e) {
                finish({type: 'request error', message: e.message}, null);
            });
            res.on('end', function () {
                parseJson(res, data);
            });
        });

        req.setTimeout(timeout * 1000, function() {
            finish({type: 'request error', message: 'RPC request timed out'}, null);
            req.abort();
        });

        req.on('error', function (e) {
            if (e.code === 'ECONNREFUSED')
                finish({type: 'offline', message: e.message}, null);
            else
                finish({type: 'request error', message: e.message}, null);
        });
        req.on('abort', function () {
            finish({type: 'request error', message: 'RPC request aborted'}, null);
        });
        req.on('close', function () {
            if (!receivedResponse)
                finish({type: 'request error', message: 'RPC request closed without a response'}, null);
        });

        req.end(jsonData);
        return req;
    }


    //Performs a batch JSON-RPC command - only uses the first configured rpc daemon
    /* First argument must have:
     [
     [ methodName, [params] ],
     [ methodName, [params] ]
     ]
     */

    function batchCmd(cmdArray, callback, timeout) {

        var requestJson = [];

        for (var i = 0; i < cmdArray.length; i++) {
            requestJson.push({
                jsonrpc: '2.0',
                method: cmdArray[i][0],
                params: cmdArray[i][1],
                id: Date.now() + Math.floor(Math.random() * 10) + i
            });
        }

        var serializedRequest = JSON.stringify(requestJson);

        performHttpRequest(instances[0], serializedRequest, function (error, result) {
            callback(error, result);
        }, timeout);
    }

    /* Sends a JSON RPC (http://json-rpc.org/wiki/specification) command to every configured daemon.
     The callback function is fired once with the result from each daemon unless streamResults is
     set to true. Returns the underlying HTTP requests for cancellation.
     Cancellation completes callbacks even before a socket has been assigned. */
    function cmd(method, params, callback, streamResults, returnRawData, requestOptions) {

        var results = [];
        var requests = [];
        requestOptions = requestOptions || {};

        var targets = requestOptions.instance ? [requestOptions.instance] :
            requestOptions.instances || instances;
        async.each(targets, function (instance, eachCallback) {

            var itemFinished = function (error, result, data) {

                var returnObj = {
                    error: error,
                    response: (result || {}).result,
                    instance: instance
                };
                if (returnRawData) returnObj.data = data;
                if (streamResults) callback(returnObj);
                else results.push(returnObj);
                eachCallback();
            };

            var requestJson = JSON.stringify({
                jsonrpc: '2.0',
                method: method,
                params: params,
                id: Date.now() + Math.floor(Math.random() * 10)
            });

            requests.push(performHttpRequest(instance, requestJson, function (error, result, data) {
                itemFinished(error, result, data);
            }, requestOptions.timeout, requestOptions.agent));


        }, function () {
            if (!streamResults) {
                callback(results);
            }
        });
        return requests;

    }


    //public members

    this.init = init;
    this.isOnline = isOnline;
    this.cmd = cmd;
    this.batchCmd = batchCmd;
}

DaemonInterface.prototype.__proto__ = events.EventEmitter.prototype;

exports.interface = DaemonInterface;
