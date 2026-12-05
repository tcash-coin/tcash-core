High performance Stratum poolserver for equihash in Node.js. One instance of this software can startup and manage multiple coin
pools, each with their own daemon and stratum port :)

# TCASH

This is TCASH's copy (CHANGES TB14b, TB14f; operator guide: `docs/tcash/pool.md`). Differences:
the coin config **must** set `"parameters": {"N": 200, "K": 9, "personalization": "TcashPoW"}`
(there is no `ZcashPoW` default: stratum carries no personalization, so a wrong default would
reject every TCASH share), requests to the daemon send `Content-Type: application/json` and
`"jsonrpc": "2.0"` (Zebra requires the header), it uses the in-repo `../equihashverify`, and it
runs on current Node.js (tested with 22). Tests: `npm install && npm test`.

# IMPORTANT

This fork preserves the daemon's `coinbasetxn` and ordered transaction bytes, including
NU6.3 v6 transactions with Ironwood bundles. It does not build a custom
coinbase or pay pool/miner fees: rewards go to the node's configured miner address.
Set the pool's reward address in Zebra's `[mining] miner_address`; s-nomp's `address`
does not override it. Nonempty `rewardRecipients` and nonempty `poolHex` fail at
pool construction. `paymentProcessing` is allowed: s-nomp distributes matured
rewards separately, without changing the coinbase. Equihash extranonces change
the header nonce only.

Zebra's `defaultroots.merkleroot` and `blockcommitmentshash` are converted from RPC
display order to header byte order. No auth-data/commitment recomputation is needed
because neither the coinbase nor the transaction list is changed. Without
`defaultroots`, the Merkle tree uses transaction IDs (`hash` in Zcash GBT), never
`authdigest` or SHA256d of v5/v6 transaction bytes.

After installing dependencies, run `npm test`. Optionally pass a saved Zebra GBT
response to `node test/blockTemplate.js /path/to/template.json`.
This checks serialization, not consensus acceptance; run real Regtest mining before
using this branch. The s-nomp `zebra-instructions.md` contains the end-to-end plan.

#### Notice
This is a module for Node.js that will do nothing on its own. Unless you're a Node.js developer who would like to
handle stratum authentication and raw share data then this module will not be of use to you. For a full featured portal
that uses this module, see [s-nomp (Some New Open Mining Portal)](https://github.com/s-nomp/s-nomp). It
handles payments, website front-end, database layer, mutli-coin/pool support, auto-switching miners between coins/pools,
etc.. The portal also has an [MPOS](https://github.com/MPOS/php-mpos) compatibility mode so that the it can function as
a drop-in-replacement for [python-stratum-mining](https://github.com/Crypto-Expert/stratum-mining).

[![NPM](https://nodei.co/npm/stratum-pool.png?downloads=true&stars=true)](https://nodei.co/npm/stratum-pool/)

#### Why
This server was built to be more efficient and easier to setup, maintain and scale than existing stratum poolservers
which are written in python. Compared to the spaghetti state of the latest
[stratum-mining python server](https://github.com/Crypto-Expert/stratum-mining/), this software should also have a
lower barrier to entry for other developers to fork and add features or fix bugs.


Features
----------------------------------
* Daemon RPC interface
* Stratum TCP socket server
* Block template / job manager
* P2P to get block notifications as peer node
* Unmodified daemon coinbase and transaction pass-through
* Connecting to multiple daemons for redundancy
* Process share submissions
* Session managing for purging DDoS/flood initiated zombie workers
* Auto ban IPs that are flooding with invalid shares
* __POW__ (proof-of-work) & __POS__ (proof-of-stake) support
* Transaction messages support
* Vardiff (variable difficulty / share limiter)
* When started with a coin deamon that hasn't finished syncing to the network it shows the blockchain download progress and initializes once synced

#### Hashing algorithms supported:
* ✓ __Equihash 200,9
* ✓ __Equihash 144,5
* ✓ __Equihash 192,7

Requirements
------------
* node v8.11
* coin daemon (preferably one with a relatively updated API and not some crapcoin :p)


Example Usage
-------------

#### Install as a node module by cloning repository

```bash
git clone https://github.com/s-nomp/node-stratum-pool.git node_modules/stratum-pool
npm update
```

#### Module usage

Create the configuration for your coin:

Possible options for `algorithm`: *equihash*.

```javascript
var myCoin = {
    "name": "Dogecoin",
    "symbol": "DOGE",
    "algorithm": "scrypt",
    "nValue": 1024, //optional - defaults to 1024
    "rValue": 1, //optional - defaults to 1
    "txMessages": false, //optional - defaults to false,

    /* Magic value only required for setting up p2p block notifications. It is found in the daemon
       source code as the pchMessageStart variable.
       For example, litecoin mainnet magic: http://git.io/Bi8YFw
       And for litecoin testnet magic: http://git.io/NXBYJA */
     "peerMagic": "fbc0b6db" //optional
     "peerMagicTestnet": "fcc1b7dc" //optional
};
```

Create and start new pool with configuration options and authentication function

```javascript
var Stratum = require('stratum-pool');

var pool = Stratum.createPool({

    "coin": myCoin,

    "address": "mi4iBXbBsydtcc5yFmsff2zCFVX4XG7qJc", //Legacy identity; configure payout on the daemon

    // Daemon coinbase mode rejects pool-controlled fee recipients.
    "rewardRecipients": {},

    "blockRefreshInterval": 1000, //How often to poll RPC daemons for new blocks, in milliseconds

    // With daemon long polling, slow the timer backstop to this interval (default: 60000 ms).
    "longPollRefreshInterval": 60000,


    /* Some miner apps will consider the pool dead/offline if it doesn't receive anything new jobs
       for around a minute, so every time we broadcast jobs, set a timeout to rebroadcast
       in this many seconds unless we find a new job. Keep this interval positive. */
    "jobRebroadcastTimeout": 55,

    // Enable for nheqminer, which ignores non-clean same-parent jobs. Default: false.
    // Recent jobs still accept shares; this only tells miners to replace their current work.
    "cleanJobsOnTemplateUpdate": false,

    //instanceId: 37, //Recommend not using this because a crypto-random one will be generated

    /* Some attackers will create thousands of workers that use up all available socket connections,
       usually the workers are zombies and don't submit shares after connecting. This features
       detects those and disconnects them. */
    "connectionTimeout": 600, //Remove workers that haven't been in contact for this many seconds

    /* Sometimes you want the block hashes even for shares that aren't block candidates. */
    "emitInvalidBlockHashes": false,

    /* Enable for client IP addresses to be detected when using a load balancer with TCP proxy
       protocol enabled, such as HAProxy with 'send-proxy' param:
       http://haproxy.1wt.eu/download/1.5/doc/configuration.txt */
    "tcpProxyProtocol": false,

    /* If a worker is submitting a high threshold of invalid shares we can temporarily ban their IP
       to reduce system/network load. Also useful to fight against flooding attacks. If running
       behind something like HAProxy be sure to enable 'tcpProxyProtocol', otherwise you'll end up
       banning your own IP address (and therefore all workers). */
    "banning": {
        "enabled": true,
        "time": 600, //How many seconds to ban worker for
        "invalidPercent": 50, //What percent of invalid shares triggers ban
        "checkThreshold": 500, //Check invalid percent when this many shares have been submitted
        "purgeInterval": 300 //Every this many seconds clear out the list of old bans
    },

    /* Each pool can have as many ports for your miners to connect to as you wish. Each port can
       be configured to use its own pool difficulty and variable difficulty settings. varDiff is
       optional and will only be used for the ports you configure it for. */
       
       //1 Diff is 8192 network. IE: .5 diff is actually 4096. 2 diff is 16384
       
    "ports": {
        "3032": { //A port for your miners to connect to
            "diff": 0.125, //the pool difficulty for this port

            /* Variable difficulty is a feature that will automatically adjust difficulty for
               individual miners based on their hashrate in order to lower networking overhead */
            "varDiff": {
                "minDiff": 0.125, //Minimum difficulty
                "maxDiff": 512, //Network difficulty will be used if it is lower than this
                "targetTime": 15, //Try to get 1 share per this many seconds
                "retargetTime": 90, //Check to see if we should retarget every this many seconds
                "variancePercent": 30 //Allow time to very this % from target without retargeting
            }
        },
        "3256": { //Another port for your miners to connect to, this port does not use varDiff
            "diff": 256 //The pool difficulty
        }
    },

    /* Recommended to have at least two daemon instances running in case one drops out-of-sync
       or offline. For redundancy, all instances will be polled for block/transaction updates
       and be used for submitting blocks. Creating a backup daemon involves spawning a daemon
       using the "-datadir=/backup" argument which creates a new daemon instance with it's own
       RPC config. For more info on this see:
          - https://en.bitcoin.it/wiki/Data_directory
          - https://en.bitcoin.it/wiki/Running_bitcoind */
    "daemons": [
        {   //Main daemon instance
            "host": "127.0.0.1",
            "port": 19332,
            "user": "litecoinrpc",
            "password": "testnet"
        },
        {   //Backup daemon instance
            "host": "127.0.0.1",
            "port": 19344,
            "user": "litecoinrpc",
            "password": "testnet"
        }
    ],


    /* This allows the pool to connect to the daemon as a node peer to receive block updates.
       It may be the most efficient way to get block updates (faster than polling, less
       intensive than blocknotify script). It requires the additional field "peerMagic" in
       the coin config. */
    "p2p": {
        "enabled": false,

        /* Host for daemon */
        "host": "127.0.0.1",

        /* Port configured for daemon (this is the actual peer port not RPC port) */
        "port": 19333,

        /* If your coin daemon is new enough (i.e. not a shitcoin) then it will support a p2p
           feature that prevents the daemon from spamming our peer node with unnecessary
           transaction data. Assume its supported but if you have problems try disabling it. */
        "disableTransactions": true

    }

}, function(ip, port , workerName, password, callback){ //stratum authorization function
    console.log("Authorize " + workerName + ":" + password + "@" + ip);
    callback({
        error: null,
        authorized: true,
        disconnect: false
    });
});
```


Listen to pool events
```javascript
/*

'data' object contains:
    job: 4, //stratum work job ID
    ip: '71.33.19.37', //ip address of client
    port: 3333, //port of the client
    worker: 'matt.worker1', //stratum worker name
    height: 443795, //block height
    blockReward: 5000000000, //the number of satoshis received as payment for solving this block
    difficulty: 64, //stratum worker difficulty
    shareDiff: 78, //actual difficulty of the share
    blockDiff: 3349, //block difficulty adjusted for share padding
    blockDiffActual: 3349 //actual difficulty for this block


    //AKA the block solution - set if block was found
    blockHash: '110c0447171ad819dd181216d5d80f41e9218e25d833a2789cb8ba289a52eee4',

    //Exists if "emitInvalidBlockHashes" is set to true
    blockHashInvalid: '110c0447171ad819dd181216d5d80f41e9218e25d833a2789cb8ba289a52eee4'

    //txHash is the coinbase transaction hash from the block
    txHash: '41bb22d6cc409f9c0bae2c39cecd2b3e3e1be213754f23d12c5d6d2003d59b1d,

    error: 'low share difficulty' //set if share is rejected for some reason
*/
pool.on('share', function(isValidShare, isValidBlock, data){

    if (isValidBlock)
        console.log('Block found');
    else if (isValidShare)
        console.log('Valid share submitted');
    else if (data.blockHash)
        console.log('We thought a block was found but it was rejected by the daemon');
    else
        console.log('Invalid share submitted')

    console.log('share data: ' + JSON.stringify(data));
});



/*
'severity': can be 'debug', 'warning', 'error'
'logKey':   can be 'system' or 'client' indicating if the error
            was caused by our system or a stratum client
*/
pool.on('log', function(severity, logKey, logText){
    console.log(severity + ': ' + '[' + logKey + '] ' + logText);
});
```

Start pool
```javascript
pool.start();
```

### Template notifications

When a daemon returns an opaque `longpollid`, the pool holds one
`getblocktemplate` request on a separate connection with a one-hour timeout.
Each response is processed as a regular template, then the next long poll starts
immediately. If an unchanged ID returns in under one second, the next request waits
out the rest of that second to avoid a busy loop. The ID stays with its issuing daemon.

Timer polling remains a backstop, using the greater of `blockRefreshInterval` and
`longPollRefreshInterval` (default: 60000 milliseconds) while long polling is active.
Without long-poll support, the existing `blockRefreshInterval` is unchanged.
An error restores that regular interval and retries long polling after one second,
without resetting the backstop deadline on each failed retry. A successful backstop
response can switch to another daemon. A response without a long-poll ID stops the
loop. Explicitly disabling timer polling still disables the backstop, but long-poll
retries remain enabled.

Both paths use the daemon's complete coinbase without a separate subsidy lookup.
Higher-height work takes precedence regardless of which request returns first; lower
heights are discarded. Same-parent fee updates come only from the active daemon's
healthy long-poll channel; ordinary responses can refresh its timestamp without
replacing its transactions or roots. Ordinary refreshes take over when that channel
is unavailable, with at most one ordinary request outstanding per daemon. Switching
channels cancels the old long poll. Responses are processed individually, and responsive
daemons remain pollable while a backup is hung. Block notifications and accepted local blocks cancel
outstanding requests before refreshing. After failover, the newly selected backend is
queried again rather than reusing an in-flight snapshot.

Conflicting parents at the same height trigger a fresh query to the active backend
(or a backup on failover), rather than applying an unordered response. The active
long-poll channel can report a reorg directly because its responses are ordered.
Heartbeats request a fresh template and use the freshest accepted timestamp, without
waiting for ordinary RPC responses. Failed or hung refreshes cannot stop heartbeats.

Transaction, Merkle-root, header-version or difficulty changes on the same parent are
broadcast immediately as new job IDs with `clean_jobs` set to false by default. Enable
`cleanJobsOnTemplateUpdate` for miners such as nheqminer that ignore non-clean jobs.
This sends `clean_jobs=true` without immediately invalidating previous jobs for share
submission. The pool retains the newest 32 jobs for the current parent; older jobs
expire, and a parent change clears the entire window. This bounds memory when work
changes frequently during a long block interval. Timestamp-only changes create new
jobs at idle rebroadcasts, not at every ordinary poll. If no changed work is available,
the heartbeat resends the current job ID with `clean_jobs=false`, preserving duplicate
share tracking and avoiding a restart of identical work, even with the clean-job override.



Credits
-------
* [vekexasia](//github.com/vekexasia) - co-developer & great tester
* [LucasJones](//github.com/LucasJones) - got p2p block notify working and implemented additional hashing algos
* [TheSeven](//github.com/TheSeven) - answering an absurd amount of my questions, found the block 1-16 problem, provided example code for peer node functionality
* [pronooob](https://dogehouse.org) - knowledgeable & helpful
* [Slush0](//github.com/slush0/stratum-mining) - stratum protocol, documentation and original python code
* [viperaus](//github.com/viperaus/stratum-mining) - scrypt adaptions to python code
* [ahmedbodi](//github.com/ahmedbodi/stratum-mining) - more algo adaptions to python code
* [steveshit](//github.com/steveshit) - ported X11 hashing algo from python to node module


Donations
---------
To support development of this project feel free to donate :)

* BTC: `1KRotMnQpxu3sePQnsVLRy3EraRFYfJQFR`
* LTC: `LKfavSDJmwiFdcgaP1bbu46hhyiWw5oFhE`
* VTC: `VgW4uFTZcimMSvcnE4cwS3bjJ6P8bcTykN`
* MAX: `mWexUXRCX5PWBmfh34p11wzS5WX2VWvTRT`
* QRK: `QehPDAhzVQWPwDPQvmn7iT3PoFUGT7o8bC`
* DRK: `XcQmhp8ANR7okWAuArcNFZ2bHSB81jpapQ`
* DOGE: `DBGGVtwAAit1NPZpRm5Nz9VUFErcvVvHYW`
* Cryptsy Trade Key: `254ca13444be14937b36c44ba29160bd8f02ff76`

License
-------
Released under the GNU General Public License v2

http://www.gnu.org/licenses/gpl-2.0.html
