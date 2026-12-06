TCASH for Linux x86-64
======================

TCASH is a privacy chain forked from Zcash. This is a TESTNET release: Testnet coins have no
value, and the Testnet can be reset. TCASH Mainnet has not launched.

Files
-----
tcash                one command that installs, runs and mines TCASH: node, wallet and miner
zebrad               the TCASH node (a fork of Zebra), with the built-in CPU miner
tcash-wallet         the TCASH wallet (a fork of Zallet); it starts tcash-wallet-zebra,
tcash-wallet-zebra   which must stay in the same directory
tcash-keygen         offline key tool: creates a seed phrase and its TCASH addresses
tcash-nheqminer      CPU miner for mining pools (stratum). It can't mine against zebrad directly
BUILD-INFO.txt       the commit and toolchains these binaries were built from
licenses/            MIT and Apache-2.0 licence texts

Needs a 64-bit x86 Linux with glibc 2.36 or newer (Debian 12, Ubuntu 24.04, Fedora 37 or newer).

Check your download first
-------------------------
Download the archive, SHA256SUMS and SHA256SUMS.minisig into one directory. In it, check the
signature of SHA256SUMS, then the archive against SHA256SUMS, and only then unpack it. Take the
TCASH release public key from the source repository's README or the website, not only from the
release page that serves the files (whoever could change the files could change that page too):

    minisign -V -P <TCASH release public key> -m SHA256SUMS
    sha256sum -c --ignore-missing SHA256SUMS
    tar -xzf tcash-<version>-linux-x86_64.tar.gz
    cd tcash-<version>-linux-x86_64

The quickest way: the one-line installer
----------------------------------------
Without downloading anything by hand, in a terminal:

    curl -fsSL https://tcash.one/install.sh | sh
    tcash init
    tcash mine start

The installer (install.sh, listed in SHA256SUMS) downloads this release, checks the archive
against SHA256SUMS (and the signature, if minisign is installed), lets tcash verify the
signature with its built-in key, installs into ~/.tcash/bin and adds that directory to your
PATH (--no-modify-path to skip; open a new terminal afterwards). Then view your recovery phrase
on your own terminal and write it down: tcash wallet backup --show.

Get started with tcash from this download
-----------------------------------------
In the unpacked directory (an AI agent can do all of this: see AGENTS.md in the source):

    ./tcash install --url ..

`install --url ..` checks SHA256SUMS.minisig again, with the release key built into tcash, and
installs this release (tcash too) into ~/.tcash/bin. Then put that directory on your PATH (add the
line to ~/.bashrc to keep it), and:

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

There is a separate archive for macOS on Apple Silicon (tcash-<version>-macos-aarch64.tar.gz).
Windows: run this Linux release in WSL 2, or use the Docker image.

Source code, documentation and the Docker image (Windows, macOS, Linux): see the release notes.

tcash-nheqminer includes Boost (Boost Software License 1.0), libsodium (ISC licence) and the GNU
C++ runtime (GPL-3.0 with the GCC Runtime Library Exception).
