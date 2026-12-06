'use strict';

// TCASH audit fixes in lib/pool.js (CHANGES POOL-14), with the daemon replaced by a stub.
const assert = require('assert');
const events = require('events');
const fs = require('fs');
const test = require('node:test');
const vm = require('vm');
const algos = require('../lib/algoProperties');
const source = fs.readFileSync(require.resolve('../lib/pool'), 'utf8');

test('POOL-14: a daemon connection failure is logged without the daemon credentials', () => {
    class Daemon extends events.EventEmitter {
        constructor(instances) { super(); this.instances = instances; }
        init() {
            this.emit('connectionFailed', this.instances.map(instance => ({
                error: {type: 'offline', message: 'connect ECONNREFUSED'}, instance: instance
            })));
        }
    }
    const context = {
        module: {}, algos: algos, process: process,
        require: name => name === './daemon.js' ? {interface: Daemon} :
            name.startsWith('./') ? require('../lib/' + name.slice(2)) : require(name),
        setInterval: () => ({}), clearInterval: () => {}, setTimeout: () => ({}), clearTimeout: () => {}
    };
    vm.runInNewContext(source, context, {filename: require.resolve('../lib/pool')});
    const pool = new context.module.exports({
        coin: {name: 'tcash', symbol: 'TCSH', algorithm: 'equihash',
            parameters: {N: 200, K: 9, personalization: 'TcashPoW'}},
        ports: {}, daemons: [{index: 0, host: '127.0.0.1', port: 18532, user: 'pool',
            password: 'hunter2-secret', passwordFile: '/etc/secret-path'}]
    });
    const logs = [];
    pool.on('log', (severity, text) => logs.push(text));
    pool.start();
    const line = logs.find(text => text.startsWith('Failed to connect daemon(s)'));
    assert.ok(line, 'the failure is logged');
    assert.match(line, /127\.0\.0\.1/);
    assert.match(line, /ECONNREFUSED/);
    assert.doesNotMatch(line, /hunter2|secret-path|"user"/);
});
