# Equihash - Zcash Implementation
nodejs native binding to check for valid Equihash solutions

**TCASH fork** (CHANGES TB14e): builds on current Node.js (tested with Node 22; the upstream
addon needed Node 10), requires all five arguments, and refuses a personalization that isn't exactly
8 bytes. For TCASH use `"TcashPoW"`, 200, 9: a TCASH pool must never fall back to `"ZcashPoW"`.

# Dependencies
````
sudo apt-get install build-essential python3 libsodium-dev libboost-dev   # Debian/Ubuntu
brew install libsodium boost                                              # macOS (Homebrew)
````
Only Boost headers are used (no Boost library is linked).

# Usage
````javascript
var ev = require('bindings')('equihashverify.node');

var header = new Buffer(..., 'hex');
var solution = new Buffer(..., 'hex'); //do not include byte size preamble "fd4005"

ev.verify(header, solution, "TcashPoW", 200, 9);
//returns boolean; throws on a personalization that isn't 8 bytes or unsupported (n, k)
````

# Test Suite:
````
npm install
npx mocha     # upstream tests plus test/tcash.js
````

