"""Runs the faucet: `python3 -I -m tcash_faucet [--env-file FILE]` (infra/faucet/README.md)."""

import argparse
import logging
import os
import secrets
import signal
import sys
import threading

from . import config as config_mod
from .address import AddressError, parse
from .captcha import Captcha
from .payer import Payer
from .store import Limits, Store
from .wallet import WalletError, WalletRpc
from .web import Faucet, serve

log = logging.getLogger("tcash-faucet")


def ip_secret(path):
    """The HMAC key for client networks: created once (0600) and kept, so limits survive restarts."""
    try:
        with open(path, "rb") as f:
            key = f.read()
        if len(key) >= 32:
            return key
    except FileNotFoundError:
        pass
    key = secrets.token_bytes(32)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(key)
    return key


def check_source(cfg, wallet):
    """Refuses to start unless the payout address is a unified address of the faucet's network with
    an Ironwood receiver, and the wallet knows the account."""
    try:
        addr = parse(cfg.from_address, cfg.network)
    except AddressError as e:
        raise SystemExit(f"tcash-faucet: FAUCET_FROM_ADDRESS: {e}")
    if addr.kind != "unified":
        raise SystemExit("tcash-faucet: FAUCET_FROM_ADDRESS must be the faucet account's unified (Ironwood) address")
    try:
        wallet.call("z_getbalanceforaccount", [cfg.account, 1])
    except WalletError as e:
        if e.code is not None:
            raise SystemExit(f"tcash-faucet: FAUCET_ACCOUNT {cfg.account}: {e}")
        log.warning("wallet not reachable yet (%s); will keep trying", e)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="tcash-faucet", description="TCASH Testnet faucet")
    ap.add_argument("--env-file", help="KEY=VALUE settings file (environment variables take precedence)")
    ap.add_argument("--log-level", default=os.environ.get("FAUCET_LOG_LEVEL", "INFO"))
    args = ap.parse_args(argv)
    logging.basicConfig(level=args.log_level.upper(), format="%(asctime)s %(levelname)s %(name)s: %(message)s")

    try:
        cfg = config_mod.load(args.env_file)
    except config_mod.ConfigError as e:
        raise SystemExit(f"tcash-faucet: {e}")
    if cfg.captcha == "none":
        log.warning("captcha disabled (FAUCET_CAPTCHA=none): only for tests and private runs")
    os.makedirs(cfg.state_dir, exist_ok=True)

    wallet = WalletRpc(cfg.wallet_url, cfg.wallet_user, cfg.wallet_password)
    check_source(cfg, wallet)
    store = Store(os.path.join(cfg.state_dir, "faucet.sqlite"),
                  Limits(cfg.window_s, cfg.per_address, cfg.per_ip, cfg.daily_cap_zat, cfg.max_queue,
                         cfg.per_net48))
    store.purge(cfg.retention_days * 86400)
    payer = Payer(wallet, store, account=cfg.account, from_address=cfg.from_address, interval_s=cfg.interval_s,
                  max_batch=cfg.max_batch, max_attempts=cfg.max_attempts, confirm_depth=cfg.confirmations,
                  low_balance_zat=cfg.low_balance_zat)
    captcha = Captcha(cfg.captcha, cfg.captcha_site_key, cfg.captcha_secret, cfg.captcha_verify_url)
    faucet = Faucet(cfg, store, payer, captcha, ip_secret(cfg.ip_key_file))
    server = serve(faucet, cfg.listen_host, cfg.listen_port)

    def purge_daily():
        while not stop.wait(3600):
            store.purge(cfg.retention_days * 86400)

    stop = threading.Event()
    threading.Thread(target=payer.run_forever, name="payer", daemon=True).start()
    threading.Thread(target=purge_daily, name="purge", daemon=True).start()

    def shutdown(signum, frame):
        log.info("stopping")
        stop.set()
        payer.stop()
        threading.Thread(target=server.shutdown, daemon=True).start()

    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGINT, shutdown)
    server.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
