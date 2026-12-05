"""TCASH Testnet faucet (infra/faucet/README.md).

Standard library only, Python 3.9 or newer. The faucet pays a fixed amount of TCSH from one Ironwood
account in `tcash-wallet` (the TCASH fork of Zallet) to TCASH Testnet addresses, driving the wallet's
JSON-RPC. It holds no keys itself.
"""

ZAT_PER_TCSH = 100_000_000
TICKER = "TCSH"


def format_tcsh(zat):
    """Formats an amount in zatoshis as TCSH with 8 decimals, never through a float."""
    if not isinstance(zat, int):
        raise TypeError("amounts are integer zatoshis")
    sign = "-" if zat < 0 else ""
    whole, frac = divmod(abs(zat), ZAT_PER_TCSH)
    return f"{sign}{whole}.{frac:08d}"


def parse_tcsh(text):
    """Parses a decimal TCSH amount (at most 8 decimals) into zatoshis."""
    text = str(text).strip()
    if not text or text.startswith(("-", "+")):
        raise ValueError(f"not a positive TCSH amount: {text!r}")
    whole, _, frac = text.partition(".")
    if not whole:
        whole = "0"
    if not whole.isdigit() or (frac and not frac.isdigit()) or len(frac) > 8:
        raise ValueError(f"not a TCSH amount with at most 8 decimals: {text!r}")
    return int(whole) * ZAT_PER_TCSH + int(frac.ljust(8, "0") or "0")
