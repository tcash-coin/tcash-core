var redis = require('redis');

module.exports = function createRedisClient(redisConfig) {

    var bSocket = ((typeof redisConfig.socket !== "undefined") && (redisConfig.socket != ""));
    var client = bSocket ?
        redis.createClient(redisConfig.socket) :
        redis.createClient(redisConfig.port, redisConfig.host);

    client.snompEndpoint = bSocket ? redisConfig.socket : redisConfig.host + ':' + redisConfig.port;

    // TCASH (CHANGES POOL-10, audit FC-33f): an 'error' event with no listener throws, so a Redis
    // restart killed every process whose client had no handler (the website's stats clients).
    // This default listener logs; the client reconnects by itself. Callers may add their own.
    client.on('error', function (err) {
        console.error('Redis client ' + client.snompEndpoint + ' error: ' + (err && err.message));
    });

    return client;
};
