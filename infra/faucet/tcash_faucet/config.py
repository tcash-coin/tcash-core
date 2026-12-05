"""Faucet settings, from environment variables (infra/faucet/README.md, "Configuration").

Secrets are never given on the command line or kept in the repository: the wallet RPC password and
the captcha secret are read from files named by `*_FILE` variables (the operator's values are never in
this repository). `FAUCET_ENV_FILE` (or `--env-file`) may name a KEY=VALUE file whose values are used
where the environment sets none.
"""

import ipaddress
import os

from . import parse_tcsh
from .address import NETWORKS

CAPTCHA_PROVIDERS = ("none", "hcaptcha", "turnstile")


class ConfigError(ValueError):
    pass


def read_env_file(path):
    values = {}
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            key, sep, value = line.partition("=")
            if not sep:
                raise ConfigError(f"{path}:{n}: expected KEY=VALUE")
            values[key.strip()] = value.strip().strip('"').strip("'")
    return values


def _secret(env, name):
    """The value of NAME, or the first line of the file named by NAME_FILE."""
    path = env.get(f"{name}_FILE")
    if path:
        try:
            with open(path, encoding="utf-8") as f:
                return f.readline().strip()
        except OSError as e:
            raise ConfigError(f"{name}_FILE: {e}") from None
    return env.get(name, "")


class Config:
    def __init__(self, env):
        def get(name, default=None, required=False):
            value = env.get(name, default)
            if required and (value is None or value == ""):
                raise ConfigError(f"{name} must be set")
            return value

        def number(name, default, cast=int, minimum=0):
            raw = get(name, str(default))
            try:
                value = cast(raw)
            except ValueError:
                raise ConfigError(f"{name}: not a number: {raw!r}") from None
            if value < minimum:
                raise ConfigError(f"{name} must be at least {minimum}")
            return value

        def tcsh(name, default):
            raw = get(name, default)
            try:
                return parse_tcsh(raw)
            except ValueError as e:
                raise ConfigError(f"{name}: {e}") from None

        self.network = get("FAUCET_NETWORK", "testnet")
        if self.network not in NETWORKS:
            raise ConfigError(f"FAUCET_NETWORK must be one of {', '.join(NETWORKS)}")
        listen = get("FAUCET_LISTEN", "127.0.0.1:8080")
        host, _, port = listen.rpartition(":")
        self.listen_host = host.strip("[]") or "127.0.0.1"
        try:
            self.listen_port = int(port)
        except ValueError:
            raise ConfigError(f"FAUCET_LISTEN: expected HOST:PORT, got {listen!r}") from None

        self.wallet_url = get("FAUCET_WALLET_RPC_URL", required=True)
        self.wallet_user = get("FAUCET_WALLET_RPC_USER", required=True)
        self.wallet_password = _secret(env, "FAUCET_WALLET_RPC_PASSWORD")
        if not self.wallet_password:
            raise ConfigError("FAUCET_WALLET_RPC_PASSWORD_FILE must name a file holding the wallet RPC password")
        self.account = get("FAUCET_ACCOUNT", required=True)
        self.from_address = get("FAUCET_FROM_ADDRESS", required=True)

        self.amount_zat = tcsh("FAUCET_AMOUNT", "1")
        if self.amount_zat <= 0:
            raise ConfigError("FAUCET_AMOUNT must be positive")
        self.window_s = number("FAUCET_WINDOW_HOURS", 24, float, 0.001) * 3600
        self.per_address = number("FAUCET_PER_ADDRESS", 1, int, 1)
        self.per_ip = number("FAUCET_PER_IP", 1, int, 1)
        self.per_net48 = number("FAUCET_PER_IPV6_48", 4 * self.per_ip, int, 1)
        self.daily_cap_zat = tcsh("FAUCET_DAILY_CAP", "200")
        self.max_queue = number("FAUCET_MAX_QUEUE", 500, int, 1)
        self.max_batch = number("FAUCET_MAX_BATCH", 20, int, 1)
        self.interval_s = number("FAUCET_INTERVAL_SECONDS", 10, float, 0.1)
        self.confirmations = number("FAUCET_CONFIRMATIONS", 3, int, 1)
        self.max_attempts = number("FAUCET_MAX_ATTEMPTS", 3, int, 1)
        self.low_balance_zat = tcsh("FAUCET_LOW_BALANCE", "20")
        self.retention_days = number("FAUCET_RETENTION_DAYS", 7, float, 1)

        self.state_dir = get("FAUCET_STATE_DIR", "/var/lib/tcash-faucet")
        self.ip_key_file = get("FAUCET_IP_KEY_FILE", os.path.join(self.state_dir, "ip-hash.key"))
        proxies = get("FAUCET_TRUSTED_PROXIES", "")
        self.trusted_proxies = []  # ip_network objects; a bare address is a /32 or /128
        for entry in (p.strip() for p in proxies.split(",")):
            if not entry:
                continue
            try:
                net = ipaddress.ip_network(entry, strict=False)
            except ValueError:
                raise ConfigError(f"FAUCET_TRUSTED_PROXIES: not an IP address or network: {entry!r}") from None
            if isinstance(net, ipaddress.IPv6Network) and net.prefixlen >= 96 and net[0].ipv4_mapped:
                net = ipaddress.ip_network(f"{net[0].ipv4_mapped}/{net.prefixlen - 96}")
            self.trusted_proxies.append(net)

        self.captcha = get("FAUCET_CAPTCHA", required=True)
        if self.captcha not in CAPTCHA_PROVIDERS:
            raise ConfigError(f"FAUCET_CAPTCHA must be one of {', '.join(CAPTCHA_PROVIDERS)}")
        self.captcha_site_key = get("FAUCET_CAPTCHA_SITE_KEY", "")
        self.captcha_secret = _secret(env, "FAUCET_CAPTCHA_SECRET")
        self.captcha_verify_url = get("FAUCET_CAPTCHA_VERIFY_URL", "")
        if self.captcha != "none" and not (self.captcha_site_key and self.captcha_secret):
            raise ConfigError("a captcha provider needs FAUCET_CAPTCHA_SITE_KEY and FAUCET_CAPTCHA_SECRET_FILE")

        self.explorer_tx_url = get("FAUCET_EXPLORER_TX_URL", "")
        if self.explorer_tx_url and "{txid}" not in self.explorer_tx_url:
            raise ConfigError("FAUCET_EXPLORER_TX_URL must contain {txid}")


def load(env_file=None, environ=None):
    environ = dict(os.environ if environ is None else environ)
    env_file = env_file or environ.get("FAUCET_ENV_FILE")
    merged = read_env_file(env_file) if env_file else {}
    merged.update(environ)
    return Config(merged)
