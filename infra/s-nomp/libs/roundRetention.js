// Bounded Redis retention for found blocks and their rounds while payouts are off (TCASH,
// CHANGES POOL-8, internal audit 2026-12-04 FC-33a; external review M13 "Redis grows").
//
// Each block the pool finds adds a `<coin>:blocksPending` member
// (`hash:txHash:height:worker:time`) and renames the round's share and time hashes to
// `<coin>:shares:round<height>` / `<coin>:shares:times<height>`. Only the payment processor
// removes them, so with payouts off (TCASH's launch setting) they grew for ever, and the stats
// pass reads the whole set every 30 s. This keeps the newest `keep` blocks and deletes the rest
// with their round hashes. It must not run with payouts on: the payment processor needs them.

function blockHeight(member) {
    var height = parseInt(String(member).split(':')[2], 10);
    return isNaN(height) ? -1 : height;
}

/**
 * client: a redis client (smembers, multi(...).exec).
 * Calls back with (error, removedMembers).
 */
exports.trimRounds = function (client, coin, keep, callback) {
    client.smembers(coin + ':blocksPending', function (error, members) {
        if (error) return callback(error);
        members = members || [];
        if (members.length <= keep) return callback(null, []);
        var sorted = members.slice().sort(function (a, b) { return blockHeight(b) - blockHeight(a); });
        var kept = Object.create(null);
        sorted.slice(0, keep).forEach(function (m) { kept[blockHeight(m)] = true; });
        var removed = sorted.slice(keep);
        var commands = [['srem', coin + ':blocksPending'].concat(removed)];
        removed.forEach(function (m) {
            var height = blockHeight(m);
            // Another kept block at the same height (an orphaned sibling) shares the round keys.
            if (height >= 0 && !kept[height]) {
                commands.push(['del', coin + ':shares:round' + height]);
                commands.push(['del', coin + ':shares:times' + height]);
            }
        });
        client.multi(commands).exec(function (err) {
            callback(err || null, err ? [] : removed);
        });
    });
};
