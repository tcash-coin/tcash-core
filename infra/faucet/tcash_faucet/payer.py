"""The payout worker (infra/faucet/README.md, "How payouts work").

One thread. Every `interval_s` it:

1. resolves wallet operations left over from a previous run;
2. takes up to `max_batch` queued requests and pays them in **one** `z_sendmany` from the faucet's
   Ironwood unified address (one output per address), then waits for the wallet to build, prove and
   broadcast it. A batch with a transparent recipient uses the privacy policy
   `AllowRevealedRecipients`, otherwise `FullPrivacy`;
3. follows sent transactions until they have `confirm_depth` confirmations. A transaction the wallet
   reports as `expired` (never mined, or reorged out, before its expiry height) is paid again once
   the wallet itself has scanned up to the expiry height (`getwalletstatus.fully_synced_height`):
   an expired transaction can never be mined, so this cannot pay twice. Nothing else triggers a re-pay;
   in particular not `confirmations = -1`, which the wallet reports for every unmined transaction;
4. reads the account's spendable Ironwood balance, which the web front end uses to refuse requests it
   can't cover, and logs a warning when it falls below `low_balance_zat` (the balance alarm).

Only one batch is in flight at a time, so the wallet never has two transactions competing for the
same notes. "Insufficient funds" puts the batch back in the queue without using up an attempt: it
clears when the next blocks confirm change or bring new coinbase.

A `z_sendmany` whose answer is lost (a timeout, a reset, a non-JSON reply: anything but "could not
connect") may still have been sent, so its requests go **in doubt** (status `unknown`) and are never
sent again automatically (audit FC-10). Each round reconciles them with the wallet: a matching
`z_sendmany` operation in `z_getoperationstatus` is adopted; a matching wallet transaction in
`z_listtransactions` marks them sent; and only when the wallet has neither the operation nor any
outgoing transaction the faucet can't account for, `op_timeout_s` after the send, are they queued
again. Anything else stays in doubt: the log says `PAYOUT IN DOUBT` and `/healthz` answers 503
until an operator resolves it. New batches wait while a fresh doubt is being reconciled.
"""

import logging
import threading
import time
from decimal import Decimal, InvalidOperation

from . import format_tcsh
from .wallet import WalletError

log = logging.getLogger("tcash-faucet.payer")

# JSON-RPC codes for a request the wallet rejects outright (bad parameter or address).
INVALID_PARAMETER_CODES = (-5, -8)

# z_listtransactions pages read when reconciling (500 transactions each).
LIST_PAGE = 500
MAX_LIST_PAGES = 40
# A mined transaction this much older than the send can't be it (block times can be off).
BLOCK_TIME_SLACK_S = 2 * 3600


def to_zat(amount):
    try:
        return int((Decimal(str(amount)) * 100_000_000).to_integral_exact())
    except (InvalidOperation, ValueError):
        return None


def is_insufficient_funds(message):
    m = message.lower()
    return "insufficient" in m or "not enough" in m


class Payer:
    def __init__(self, wallet, store, *, account, from_address, interval_s=10, max_batch=20,
                 max_attempts=3, confirm_depth=3, op_timeout_s=600, low_balance_zat=0, minconf=1,
                 sleep=time.sleep, clock=time.monotonic):
        self.wallet = wallet
        self.store = store
        self.account = account
        self.from_address = from_address
        self.interval_s = interval_s
        self.max_batch = max_batch
        self.max_attempts = max_attempts
        self.confirm_depth = confirm_depth
        self.op_timeout_s = op_timeout_s
        self.low_balance_zat = low_balance_zat
        self.minconf = minconf
        self.sleep = sleep
        self.clock = clock
        # Read by the web front end.
        self.balance_zat = None
        self.wallet_ok = False
        self.synced_height = None
        self.low_balance = False
        self.last_error = None
        self.in_doubt = 0
        self._doubt_reported = set()
        self._stop = threading.Event()

    # --- the loop --------------------------------------------------------------------------------

    def run_forever(self):
        log.info("payer started: account %s, from %s…", self.account, self.from_address[:20])
        while not self._stop.is_set():
            self.tick()
            self._stop.wait(self.interval_s)

    def stop(self):
        self._stop.set()

    def tick(self):
        """One round of work; never raises (errors are logged and kept in `last_error`)."""
        try:
            self.refresh_balance()
            self.resolve_pending_operations()
            try:
                self.reconcile_in_doubt()
            except WalletError as e:
                if e.code is None:
                    raise
                log.error("reconciling payouts in doubt failed: %s", e)
            except Exception:  # noqa: BLE001 - payouts not in doubt must go on
                log.exception("reconciling payouts in doubt failed")
            self.follow_sent()
            self.pay_next_batch()
            self.wallet_ok = True
        except WalletError as e:
            self.wallet_ok = False
            self.last_error = str(e)
            log.warning("wallet unavailable: %s", e)
        except Exception:  # noqa: BLE001 - the worker must keep running
            self.last_error = "internal error"
            log.exception("payer round failed")

    # --- balance ---------------------------------------------------------------------------------

    def refresh_balance(self):
        status = self.wallet.call("getwalletstatus")
        self.synced_height = status.get("fully_synced_height")
        bal = self.wallet.call("z_getbalanceforaccount", [self.account, self.minconf])
        zat = int(((bal.get("pools") or {}).get("ironwood") or {}).get("valueZat", 0))
        self.balance_zat = zat
        low = zat < self.low_balance_zat
        if low and not self.low_balance:
            log.warning("BALANCE LOW: %s TCSH spendable, alarm threshold %s TCSH",
                        format_tcsh(zat), format_tcsh(self.low_balance_zat))
        elif self.low_balance and not low:
            log.info("balance recovered: %s TCSH", format_tcsh(zat))
        self.low_balance = low

    # --- sending ---------------------------------------------------------------------------------

    def pay_next_batch(self):
        if self._fresh_doubt():
            return  # the wallet may still be working on the batch in doubt
        batch = self.store.take_batch(self.max_batch)
        if batch:
            self.send(batch)

    def _fresh_doubt(self):
        now = self.store.clock()
        return any(now - r["updated"] < self.op_timeout_s for g in self.store.in_doubt() for r in g)

    def send(self, batch):
        if not batch:
            return
        ids = [r["id"] for r in batch]
        amounts = {}
        for r in batch:  # one output per address
            amounts[r["address"]] = amounts.get(r["address"], 0) + r["amount_zat"]
        recipients = [{"address": a, "amount": format_tcsh(z)} for a, z in amounts.items()]
        transparent = any(r["kind"] != "unified" for r in batch)
        policy = "AllowRevealedRecipients" if transparent else "FullPrivacy"
        batch_id = batch[0]["batch"]
        if not self.store.hand_over(sum(amounts.values()), batch_id):
            log.error("hand-overs to the wallet would exceed the daily cap; %d payouts wait", len(ids))
            self.store.requeue(ids, "daily cap of hand-overs reached")
            return
        try:
            opid = self.wallet.call("z_sendmany", [self.from_address, recipients, self.minconf, None, policy])
        except WalletError as e:
            if e.code is None and e.not_sent:  # the call never reached the wallet
                self.store.release(batch_id)
                self.store.requeue(ids, str(e))
                raise
            if e.code is None:
                # The answer was lost: the wallet may have sent it. Never send it again blindly.
                self.store.mark_in_doubt(ids, f"z_sendmany answer lost: {e}", self.synced_height)
                self.in_doubt += len(ids)
                log.error("PAYOUT IN DOUBT: z_sendmany for %d payouts (%s TCSH) failed without an "
                          "answer (%s); reconciling with the wallet, not sending again",
                          len(ids), format_tcsh(sum(amounts.values())), e)
                raise
            self.store.release(batch_id)
            if is_insufficient_funds(str(e)):
                log.info("insufficient spendable funds for %d payouts; retrying later", len(ids))
                self.store.requeue(ids, str(e))
                return
            if len(batch) > 1 and e.code in INVALID_PARAMETER_CODES:
                # One recipient spoils the batch: pay each request on its own to find it.
                log.warning("batch of %d refused (%s); sending one by one", len(batch), e)
                self.store.requeue(ids, str(e))
                for i in ids:
                    self.send(self.store.take([i]))
                return
            log.warning("z_sendmany refused %d payouts: %s", len(ids), e)
            self.store.retry_or_fail(ids, str(e), self.max_attempts)
            return
        self.store.set_operation(ids, opid)
        log.info("sending %d payouts (%s), operation %s", len(ids), policy, opid)
        self.finish_operation(ids, opid)

    def finish_operation(self, ids, opid, wait=True):
        """Waits for operation `opid` (if `wait`) and records its outcome. Returns False if it is
        still running."""
        deadline = self.clock() + (self.op_timeout_s if wait else 0)
        while True:
            status = self.wallet.call("z_getoperationstatus", [[opid]])
            if not status:
                # The wallet doesn't know the operation (it restarted): we can't tell whether the
                # transaction was broadcast, so don't pay again automatically.
                log.error("operation %s unknown to the wallet; %d payouts marked failed", opid, len(ids))
                self.store.fail(ids, "wallet lost the operation")
                return True
            if status[0].get("status") not in ("queued", "executing"):
                break
            if self.clock() >= deadline:
                return False
            self.sleep(1)
        result = self.wallet.call("z_getoperationresult", [[opid]])
        entry = result[0] if result else {}
        if entry.get("status") == "success":
            txid = (entry.get("result") or {}).get("txid")
            self.store.mark_sent(ids, txid)
            log.info("sent %d payouts in %s", len(ids), txid)
            return True
        message = str((entry.get("error") or {}).get("message", entry.get("status", "failed")))
        self._release(ids)  # a failed operation sent nothing
        if is_insufficient_funds(message):
            self.store.requeue(ids, message)
        else:
            log.warning("operation %s failed: %s", opid, message)
            self.store.retry_or_fail(ids, message, self.max_attempts)
        return True

    def _release(self, ids):
        row = self.store.get(ids[0]) if ids else None
        if row and row.get("batch"):
            self.store.release(row["batch"])

    def resolve_pending_operations(self):
        pending = {}
        for r in self.store.sending_with_operation():
            pending.setdefault(r["opid"], []).append(r["id"])
        for opid, ids in pending.items():
            self.finish_operation(ids, opid, wait=False)

    # --- payouts in doubt ------------------------------------------------------------------------

    def reconcile_in_doubt(self):
        groups = self.store.in_doubt()
        self.in_doubt = sum(len(g) for g in groups)
        if not groups:
            self._doubt_reported.clear()
            return
        ops = self.wallet.call("z_getoperationstatus", [[]]) or []
        known_opids = self.store.known_opids()
        txs = None  # read once, when needed
        for rows in groups:
            ids = [r["id"] for r in rows]
            wanted = {}
            for r in rows:
                wanted[r["address"]] = wanted.get(r["address"], 0) + r["amount_zat"]
            matching = [o for o in ops if o.get("id") not in known_opids and self._op_pays(o, wanted)]
            if len(matching) == 1:
                opid = matching[0]["id"]
                log.warning("payouts %s in doubt: found their wallet operation %s", ids, opid)
                self.store.adopt_operation(ids, opid)
                known_opids.add(opid)
                continue
            if txs is None:
                txs = self._recent_outgoing()
            since = min(r["updated"] for r in rows) - BLOCK_TIME_SLACK_S
            candidates = [t for t in txs if t.get("block_time") is None or t["block_time"] >= since]
            paying = [t for t in candidates if self._tx_pays(t, wanted)]
            if len(matching) == 0 and len(paying) == 1:
                txid = paying[0]["txid"]
                log.warning("payouts %s in doubt: the wallet sent them in %s", ids, txid)
                self.store.mark_sent(ids, txid)
                continue
            age = self.store.clock() - max(r["updated"] for r in rows)
            if not matching and not candidates and age >= self.op_timeout_s:
                log.warning("payouts %s in doubt: the wallet has no operation and no unaccounted "
                            "transaction for them; queued again", ids)
                if rows[0]["batch"]:
                    self.store.release(rows[0]["batch"])
                self.store.requeue(ids, "not sent (reconciled with the wallet)")
                continue
            key = tuple(ids)
            if key not in self._doubt_reported and age >= self.op_timeout_s:
                self._doubt_reported.add(key)
                log.error("PAYOUT IN DOUBT: requests %s (%s TCSH) can't be reconciled automatically "
                          "(%d matching operations, %d unaccounted outgoing transactions); not sending "
                          "them again. Check the wallet and resolve them by hand (README)",
                          ids, format_tcsh(sum(wanted.values())), len(matching), len(candidates))
        self.in_doubt = sum(len(g) for g in self.store.in_doubt())

    def _op_pays(self, op, wanted):
        """Whether wallet operation `op` is a z_sendmany from the faucet paying exactly `wanted`."""
        if op.get("method") != "z_sendmany":
            return False
        params = op.get("params") or {}
        if params.get("fromaddress") != self.from_address:
            return False
        paid = {}
        for a in params.get("amounts") or []:
            zat = to_zat(a.get("amount"))
            if zat is None or not isinstance(a.get("address"), str):
                return False
            paid[a["address"]] = paid.get(a["address"], 0) + zat
        return paid == wanted

    @staticmethod
    def _tx_pays(tx, wanted):
        """Whether wallet transaction `tx`'s outputs to others are exactly `wanted`."""
        paid = {}
        for o in tx.get("outputs") or []:
            if o.get("is_change") or o.get("to_account"):
                continue
            addresses = {o.get("to_address"), o.get("unified_address")} & set(wanted)
            if len(addresses) != 1:
                return False
            (address,) = addresses
            paid[address] = paid.get(address, 0) + int(o.get("value", 0))
        return paid == wanted

    def _recent_outgoing(self):
        """The account's outgoing wallet transactions the faucet has no record of (any of them
        could be a send in doubt)."""
        known = self.store.known_txids()
        heights = [r["doubt_height"] for g in self.store.in_doubt() for r in g]
        start = None if any(h is None for h in heights) else max(0, min(heights) - 10)
        out = []
        for page in range(MAX_LIST_PAGES):
            txs = self.wallet.call("z_listtransactions", [self.account, start, None, page * LIST_PAGE, LIST_PAGE])
            out += [t for t in txs if int(t.get("account_balance_delta", 0)) < 0 and t.get("txid") not in known]
            if len(txs) < LIST_PAGE:
                return out
        raise RuntimeError("z_listtransactions: too many transactions to reconcile payouts in doubt")

    # --- confirmations ---------------------------------------------------------------------------

    def follow_sent(self):
        for txid, ids in self.store.unconfirmed_txids().items():
            try:
                tx = self.wallet.call("z_viewtransaction", [txid])
            except WalletError as e:
                if e.code is None:
                    raise
                log.warning("z_viewtransaction %s: %s", txid, e)
                continue
            status, confs = tx.get("status"), int(tx.get("confirmations", 0))
            if status == "mined" and confs >= self.confirm_depth:
                self.store.mark_confirmed(txid)
            elif status == "expired":
                # Only "expired" means the transaction can never be mined. `confirmations` is -1 for
                # every unmined transaction, even one waiting in the mempool (upstream Zallet
                # issue 237), so it must not be read as "gone".
                #
                # The wallet says "expired" when it has no mined height for the transaction and the
                # node's tip is past its expiry height, so a wallet that hasn't scanned that far
                # calls a mined transaction expired. Trust it only once the wallet has scanned the
                # expiry height itself (audit FC-11).
                expiry = int(tx.get("expiryheight") or 0)
                if not expiry or self.synced_height is None or self.synced_height < expiry:
                    log.info("transaction %s reported expired, but the wallet has scanned to %s of its "
                             "expiry height %s; waiting", txid, self.synced_height, expiry or "unknown")
                    continue
                log.warning("transaction %s %s; paying its %d requests again", txid, status, len(ids))
                self._release(ids)
                self.store.requeue(ids, f"transaction {txid} {status}")
