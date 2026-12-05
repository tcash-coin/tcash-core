//! Server-rendered HTML pages. No JavaScript; `maud` escapes every interpolated value.

use maud::{html, Markup, DOCTYPE};

use crate::{
    explorer::{AddressKind, AddressView, BlockView, PoolStatus, Status, TxView},
    network::Network,
    units::{ago, tcsh, utc},
};

pub const STYLE: &str = include_str!("style.css");

fn layout(network: Network, title: &str, query: &str, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · TCASH " (network.name()) " Explorer" }
                link rel="stylesheet" href="/style.css";
            }
            body {
                a.skip href="#main" { "Skip to content" }
                header {
                    a.brand href="/" { "TCASH " (network.name()) " Explorer" }
                    form role="search" action="/search" method="get" {
                        label for="q" { "Search" }
                        input #q type="search" name="q" value=(query) maxlength="512"
                            placeholder="Height, hash, T… or tcpq… address" autocomplete="off";
                        button type="submit" { "Search" }
                    }
                }
                main #main { (body) }
                footer {
                    p { "Amounts in TCSH (1 TCSH = 100,000,000 zatoshi). Ironwood amounts are private: only each "
                        "transaction's public value balance is shown. "
                        a href="/api" { "JSON API" } }
                }
            }
        }
    }
}

fn hash_link(kind: &str, hash: &str) -> Markup {
    html! { a.hash href={ "/" (kind) "/" (hash) } { code { (hash) } } }
}

fn opt_time(time: Option<i64>) -> Markup {
    html! { @if let Some(t) = time { time datetime=(t) { (utc(t)) } } @else { "—" } }
}

/// How long ago a block arrived: from when the explorer first saw it if it did (EXP2-7), else from
/// its header time (the miner's clock).
fn block_age(first_seen: Option<i64>, time: Option<i64>, now: i64) -> Markup {
    html! {
        @match (first_seen, time) {
            (Some(seen), _) => { (ago(seen, now)) }
            (None, Some(t)) => { (ago(t, now)) " (header time)" }
            (None, None) => { "—" }
        }
    }
}

fn address_link(address: &Option<String>) -> Markup {
    html! {
        @match address {
            Some(a) => a href={ "/address/" (a) } { code { (a) } },
            None => "—",
        }
    }
}

fn pool_status(status: PoolStatus) -> &'static str {
    match status {
        PoolStatus::Active => "active",
        PoolStatus::Unsupported => "unsupported on TCASH",
    }
}

pub fn home(status: &Status, now: i64) -> Markup {
    let body = html! {
        h1 { "TCASH " (status.network.name()) }
        dl.facts {
            dt { "Tip height" } dd { a href={ "/block/" (status.tip_height) } { (status.tip_height) } }
            dt { "Tip hash" } dd { (hash_link("block", &status.tip_hash)) }
            dt { "Difficulty" } dd { (format!("{:.6}", status.difficulty)) }
            @if let Some(supply) = status.supply_zat { dt { "Total supply" } dd { (tcsh(supply)) } }
            @if let Some(nsm) = status.nsm_zat { dt { "NSM balance" } dd { (tcsh(nsm)) } }
            dt { "Mempool" } dd { (status.mempool_transactions) " transactions" }
        }
        h2 { "Value pools" }
        table {
            thead { tr { th scope="col" { "Pool" } th scope="col" { "Status" } th.num scope="col" { "Value" } } }
            tbody {
                @for pool in &status.pools {
                    tr {
                        th scope="row" { (pool.name) }
                        td { (pool_status(pool.status)) }
                        td.num { (tcsh(pool.value_zat)) }
                    }
                }
            }
        }
        h2 { "Latest blocks" }
        table {
            thead { tr { th scope="col" { "Height" } th scope="col" { "Hash" } th scope="col" { "Age" }
                th scope="col" { "Header time" }
                th.num scope="col" { "Transactions" } th.num scope="col" { "Size (bytes)" } } }
            tbody {
                @for b in &status.latest_blocks {
                    tr {
                        td { a href={ "/block/" (b.height) } { (b.height) } }
                        td { (hash_link("block", &b.hash)) }
                        td { (block_age(b.first_seen, b.time, now)) }
                        td { (opt_time(b.time)) }
                        td.num { (b.transactions) }
                        td.num { @if let Some(s) = b.size { (s) } @else { "—" } }
                    }
                }
            }
        }
    };
    layout(status.network, "Home", "", body)
}

pub fn block(network: Network, b: &BlockView, now: i64) -> Markup {
    let body = html! {
        h1 { "Block " (b.height) }
        dl.facts {
            dt { "Hash" } dd { code { (b.hash) } }
            dt { "Confirmations" } dd { (b.confirmations) }
            dt { "Age" } dd { (block_age(b.first_seen, b.time, now)) }
            dt { "Header time" } dd { (opt_time(b.time)) }
            @if let Some(seen) = b.first_seen { dt { "First seen" } dd { (opt_time(Some(seen))) } }
            dt { "Previous block" } dd { @if let Some(p) = &b.previous_block_hash { (hash_link("block", p)) } @else { "—" } }
            dt { "Next block" } dd { @if let Some(n) = &b.next_block_hash { (hash_link("block", n)) } @else { "—" } }
            @if let Some(s) = b.size { dt { "Size" } dd { (s) " bytes" } }
            @if let Some(v) = b.version { dt { "Version" } dd { (v) } }
            @if let Some(d) = b.difficulty { dt { "Difficulty" } dd { (format!("{d:.6}")) } }
            @if let Some(bits) = &b.bits { dt { "Bits" } dd { code { (bits) } } }
            @if let Some(m) = &b.merkle_root { dt { "Merkle root" } dd { code { (m) } } }
        }
        h2 { "Transactions (" (b.transactions.len()) ")" }
        table {
            thead { tr { th scope="col" { "Transaction" } th.num scope="col" { "Transparent in/out" }
                th.num scope="col" { "PQ3 in/out" } th.num scope="col" { "Ironwood actions" }
                th.num scope="col" { "Public outputs" } } }
            tbody {
                @for t in &b.transactions {
                    tr {
                        td { (hash_link("tx", &t.txid)) @if t.coinbase { " " span.tag { "coinbase" } } }
                        td.num { (t.transparent_inputs) " / " (t.transparent_outputs) }
                        td.num { (t.pq_inputs) " / " (t.pq_outputs) }
                        td.num { (t.ironwood_actions) }
                        td.num { (tcsh(t.public_output_zat)) }
                    }
                }
            }
        }
    };
    layout(network, &format!("Block {}", b.height), "", body)
}

fn value_balance(zat: i64) -> Markup {
    html! {
        (tcsh(zat))
        @if zat < 0 { " (" (tcsh(-zat)) " entering the pool)" }
        @else if zat > 0 { " (" (tcsh(zat)) " leaving the pool)" }
    }
}

pub fn transaction(network: Network, t: &TxView) -> Markup {
    let body = html! {
        h1 { "Transaction" }
        p { code.wrap { (t.txid) } }
        dl.facts {
            dt { "Status" }
            dd {
                @match (t.height, &t.block_hash) {
                    (Some(h), Some(hash)) => { "Mined in block " a href={ "/block/" (hash) } { (h) } ", " (t.confirmations) " confirmations" },
                    (Some(h), None) => { "Mined in block " a href={ "/block/" (h) } { (h) } },
                    _ => "In the mempool (unconfirmed)",
                }
            }
            dt { "Time" } dd { (opt_time(t.time)) }
            @if t.coinbase { dt { "Type" } dd { "Coinbase (block reward)" } }
            @if let Some(v) = t.version { dt { "Version" } dd { (v) } }
            @if let Some(s) = t.size { dt { "Size" } dd { (s) " bytes" } }
            @if let Some(e) = t.expiry_height { dt { "Expiry height" } dd { (e) } }
            dt { "Fee" } dd { @if let Some(f) = t.fee_zat { (tcsh(f)) } @else { "—" } }
        }

        h2 { "Transparent inputs (" (t.inputs.len()) ")" }
        @if t.inputs.is_empty() { p { "None." } } @else {
            table {
                thead { tr { th scope="col" { "Spends" } th scope="col" { "Address" } th.num scope="col" { "Value" } } }
                tbody {
                    @for i in &t.inputs {
                        tr {
                            @if let Some(c) = &i.coinbase {
                                td colspan="2" { "Coinbase " code.wrap { (c) } }
                                td.num { "—" }
                            } @else {
                                td { @if let Some(p) = &i.prev_txid { (hash_link("tx", p)) ":" (i.prev_index.unwrap_or_default()) } }
                                td { (address_link(&i.address)) }
                                td.num { @if let Some(v) = i.value_zat { (tcsh(v)) } @else { "—" } }
                            }
                        }
                    }
                }
            }
        }

        h2 { "Transparent outputs (" (t.outputs.len()) ")" }
        @if t.outputs.is_empty() { p { "None." } } @else {
            table {
                thead { tr { th.num scope="col" { "#" } th scope="col" { "Address" } th scope="col" { "Type" } th.num scope="col" { "Value" } } }
                tbody {
                    @for o in &t.outputs {
                        tr { td.num { (o.index) } td { (address_link(&o.address)) } td { (o.kind) } td.num { (tcsh(o.value_zat)) } }
                    }
                }
            }
        }

        h2 { "PQ3 inputs (" (t.pq_inputs.len()) ")" }
        @if t.pq_inputs.is_empty() { p { "None." } } @else {
            table {
                thead { tr { th scope="col" { "Spends" } th scope="col" { "Address" } th scope="col" { "Algorithm" }
                    th scope="col" { "Key hash" } th.num scope="col" { "Value" } } }
                tbody {
                    @for i in &t.pq_inputs {
                        tr {
                            td { (hash_link("tx", &i.prev_txid)) ":" (i.prev_index) }
                            td { (address_link(&i.address)) }
                            td { (i.alg_name) " (" (i.alg) ")" }
                            td { @if let Some(k) = &i.key_hash { code.wrap { (k) } } @else { "—" } }
                            td.num { @if let Some(v) = i.value_zat { (tcsh(v)) } @else { "—" } }
                        }
                    }
                }
            }
        }

        h2 { "PQ3 outputs (" (t.pq_outputs.len()) ")" }
        @if t.pq_outputs.is_empty() { p { "None." } } @else {
            table {
                thead { tr { th.num scope="col" { "#" } th scope="col" { "Address" } th scope="col" { "Algorithm" }
                    th scope="col" { "Key hash" } th.num scope="col" { "Value" } } }
                tbody {
                    @for o in &t.pq_outputs {
                        tr {
                            td.num { (o.index) }
                            td { (address_link(&o.address)) }
                            td { (o.alg_name) " (" (o.alg) ")" }
                            td { code.wrap { (o.key_hash) } }
                            td.num { (tcsh(o.value_zat)) }
                        }
                    }
                }
            }
        }

        h2 { "Ironwood (shielded)" }
        dl.facts {
            dt { "Actions" } dd { (t.ironwood.actions) }
            dt { "Value balance" } dd { (value_balance(t.ironwood.value_balance_zat)) }
        }
        p.note { "Ironwood senders, recipients and amounts are private. The value balance is the public net flow into or out of the pool." }
        @if t.unsupported_pool_data {
            p.note { "This transaction carries data of a pool TCASH does not use." }
        }
    };
    layout(network, "Transaction", "", body)
}

pub fn address(network: Network, a: &AddressView) -> Markup {
    let kind = match a.kind {
        AddressKind::Transparent => "Transparent address",
        AddressKind::Pq3 => "PQ3 address (post-quantum transparent)",
    };
    let body = html! {
        h1 { (kind) }
        p { code.wrap { (a.address) } }
        dl.facts {
            dt { "Balance" } dd { (tcsh(a.balance_zat)) }
            dt { "Total received" } dd { (tcsh(a.received_zat)) }
            dt { "Transactions" } dd { (a.transaction_count) }
            dt { "Unspent outputs" } dd { (a.utxo_count) }
        }
        h2 { "Transactions" @if a.pages > 1 { " (page " (a.page) " of " (a.pages) ")" } }
        @if a.txids.is_empty() { p { "None." } } @else {
            ul.txids { @for t in &a.txids { li { (hash_link("tx", t)) } } }
        }
        @if a.pages > 1 {
            nav aria-label="Pages" {
                @if a.page > 1 { a href={ "/address/" (a.address) "?page=" (a.page - 1) } rel="prev" { "Newer" } " " }
                @if a.page < a.pages { a href={ "/address/" (a.address) "?page=" (a.page + 1) } rel="next" { "Older" } }
            }
        }
        h2 { "Unspent outputs" @if a.utxo_count > a.utxos.len() { " (newest " (a.utxos.len()) " of " (a.utxo_count) ")" } }
        @if a.utxos.is_empty() { p { "None." } } @else {
            table {
                thead { tr { th scope="col" { "Output" } th.num scope="col" { "Height" } th.num scope="col" { "Value" } } }
                tbody {
                    @for u in &a.utxos {
                        tr { td { (hash_link("tx", &u.txid)) ":" (u.index) } td.num { (u.height) } td.num { (tcsh(u.value_zat)) } }
                    }
                }
            }
        }
    };
    layout(network, kind, &a.address, body)
}

pub fn message(network: Network, title: &str, text: &str, query: &str) -> Markup {
    layout(network, title, query, html! { h1 { (title) } p { (text) } })
}

pub fn api_index(network: Network) -> Markup {
    let body = html! {
        h1 { "JSON API" }
        p { "Read-only. Amounts are integers in zatoshi (1 TCSH = 100,000,000 zatoshi)." }
        ul {
            li { code { "GET /api/v1/status" } " — tip, difficulty, value pools, latest blocks" }
            li { code { "GET /api/v1/block/{height-or-hash}" } }
            li { code { "GET /api/v1/tx/{txid}" } }
            li { code { "GET /api/v1/address/{address}?page=N" } " — T… or tcpq… addresses" }
        }
    };
    layout(network, "JSON API", "", body)
}
