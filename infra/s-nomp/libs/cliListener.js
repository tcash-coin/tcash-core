var events = require('events');
var net = require('net');

// TCASH (CHANGES POOL-9, audit FC-33c): upstream parsed each CLI line with JSON.parse inside the
// socket's data handler (the surrounding try/catch only covered setting up the handlers), so one
// malformed line from any local process threw out of the master and killed the pool. Each line
// is now parsed and dispatched inside try/catch, a connection may send at most 64 KB, and a bad
// command gets an error reply. The port is unauthenticated: keep `cliServer` on 127.0.0.1, or
// set `cliPort` to 0 to turn the listener off (TCASH's pool doesn't use it: zebrad has no
// blocknotify).
var MAX_COMMAND_BYTES = 64 * 1024;

var listener = module.exports = function listener(server, port){

    var _this = this;

    var emitLog = function(text){
        _this.emit('log', text);
    };

    this.handleLine = function(line, reply){
        var message;
        try {
            message = JSON.parse(line);
        }
        catch(e){
            emitLog('CLI listener failed to parse message ' + JSON.stringify(String(line).slice(0, 200)));
            reply('invalid command: not JSON');
            return;
        }
        if (!message || typeof message.command !== 'string' ||
            (message.params !== undefined && !Array.isArray(message.params))){
            reply('invalid command');
            return;
        }
        try {
            _this.emit('command', message.command, message.params || [], message.options || {}, reply);
        }
        catch(e){
            emitLog('CLI command ' + JSON.stringify(message.command) + ' failed: ' + (e && e.message));
            reply('command failed');
        }
    };

    this.start = function(){
        _this.server = net.createServer(function(c) {

            var data = '';
            c.on('data', function (d) {
                data += d;
                if (data.length > MAX_COMMAND_BYTES){
                    c.destroy();
                    return;
                }
                if (data.slice(-1) === '\n') {
                    var line = data;
                    data = '';
                    _this.handleLine(line, function(message){
                        c.end(message);
                    });
                }
            });
            c.on('end', function () {

            });
            c.on('error', function () {

            });

        }).listen(port, server, function() {
            emitLog('CLI listening on  ' + server + ":" + port)
        });
        return _this.server;
    }

};

listener.prototype.__proto__ = events.EventEmitter.prototype;
