TCASH for macOS on Apple Silicon
================================

TCASH is a privacy chain forked from Zcash. This is a TESTNET release: Testnet coins have no
value, and the Testnet can be reset. TCASH Mainnet has not launched.

Files
-----
tcash                one command that installs, runs and mines TCASH: node, wallet and miner
zebrad               the TCASH node (a fork of Zebra), with the built-in CPU miner
tcash-wallet         the TCASH wallet (a fork of Zallet); it starts tcash-wallet-zebra,
tcash-wallet-zebra   which must stay in the same directory
tcash-keygen         offline key tool: creates a seed phrase and its TCASH addresses
BUILD-INFO.txt       the commit and toolchains these binaries were built from
licenses/            MIT and Apache-2.0 licence texts

Needs a Mac with Apple Silicon (M1 or newer) and macOS 11 or newer. Intel Macs: use the Docker
image (see the release notes).

There is no pool miner (tcash-nheqminer) for macOS: it is built for Linux x86-64 only. Solo mining
with the node's built-in CPU miner works (`tcash mine start`); for a pool, run the miner in Docker.

These programs are not signed by an Apple developer ID and not notarized. macOS refuses to run
a downloaded program like that ("cannot be opened", "Apple could not verify") until you tell it
that you trust it. Do that only after the two checks below.

Check your download first
-------------------------
Download the archive, SHA256SUMS and SHA256SUMS.minisig into one directory. In it, check the
signature of SHA256SUMS (the release notes give the TCASH release public key; `brew install
minisign`), then the archive against SHA256SUMS, and only then unpack it:

    minisign -V -P <TCASH release public key> -m SHA256SUMS
    shasum -a 256 -c --ignore-missing SHA256SUMS
    tar -xzf tcash-<version>-macos-aarch64.tar.gz
    cd tcash-<version>-macos-aarch64

The first command must print "Signature and comment signature verified" and
"Trusted comment: TCASH <version>"; the second "tcash-<version>-macos-aarch64.tar.gz: OK".

Let macOS run them
------------------
A browser marks what it downloads as quarantined (the attribute com.apple.quarantine), and
unpacking can pass the mark on to the programs. Once both checks above have passed, remove it,
in the unpacked directory:

    xattr -dr com.apple.quarantine .

Or, without the Terminal: Control-click (right-click) `tcash` in the Finder, choose Open, then
Open again in the dialog. On macOS 15 and newer that dialog has no Open button: open System
Settings > Privacy & Security and click "Open Anyway" next to the message about `tcash`. Do this
for each program you run directly.

Files fetched with curl or wget aren't quarantined, and need neither step.

The quickest way: the one-line installer
----------------------------------------
Without downloading anything by hand, in Terminal:

    curl -fsSL https://tcash.one/install.sh | sh
    tcash init
    tcash mine start

The installer (install.sh, listed in SHA256SUMS) downloads this release with curl (so nothing is
quarantined), checks the archive against SHA256SUMS (and the signature, if minisign is
installed), lets tcash verify the signature with its built-in key, installs into ~/.tcash/bin
and adds that directory to your PATH (--no-modify-path to skip; open a new terminal
afterwards). Then view your recovery phrase on your own terminal and write it down: tcash
wallet backup --show.

Get started with tcash from this download
-----------------------------------------
In the unpacked directory (an AI agent can do all of this: see AGENTS.md in the source):

    ./tcash install --url ..

`install --url ..` checks SHA256SUMS.minisig again, with the release key built into tcash,
installs this release (tcash too) into ~/.tcash/bin and makes sure the binaries it verified carry
no quarantine mark (its output says so). Then put that directory on your PATH (add the line to
~/.zshrc to keep it), and:

    export PATH="$HOME/.tcash/bin:$PATH"
    tcash init                       # creates your wallet, usable at once
    tcash mine start                 # starts the node and mines to your wallet
    tcash wallet backup --show       # write the 24 words on paper
    tcash wallet backup --confirm    # once they are written down

`tcash doctor` says what is wrong and how to fix it; `tcash update` installs a newer release,
tcash itself included. You
can delete the download directory afterwards. Once a day tcash checks GitHub for a newer signed
release and tells you (it never installs anything by itself); GitHub sees your IP address. Turn it
off with `update_check = false` in ~/.tcash/config.toml or TCASH_NO_UPDATE_CHECK=1.

Or run the programs yourself
----------------------------
Run a Testnet node:

    printf '[network]\nnetwork = "TcashTestnet"\ninitial_testnet_peers = ["testnet.seeder.tcash.one:18533"]\n' > zebrad.toml
    ./zebrad -c zebrad.toml start

Mine on Testnet: create an address on your own machine (keep the seed file safe and private):

    ./tcash-keygen new --network testnet --seed-file tcash-testnet.seed

Add the printed post-quantum address (tcpqtest1...) to zebrad.toml and restart zebrad:

    [mining]
    miner_address = "tcpqtest1..."
    internal_miner = true

The miner mines only while zebrad has peers and is synced: a node that can't reach the network
waits instead of mining a chain of its own.

Source code, documentation and the Docker image (Windows, macOS, Linux): see the release notes.
