use abscissa_core::Runnable;
use transparent::keys::IncomingViewingKey;
use zcash_client_backend::data_api::{AccountBirthday, WalletRead, WalletWrite, chain::ChainState};
use zcash_keys::encoding::AddressCodec;
use zcash_primitives::block::BlockHash;
use zcash_protocol::consensus::{BlockHeight, NetworkType, Parameters};

use crate::{
    cli::GenerateAccountAndMinerAddressCmd,
    commands::AsyncRunnable,
    components::{database::Database, keystore::KeyStore},
    error::{Error, ErrorKind},
    fl,
    prelude::*,
};

impl AsyncRunnable for GenerateAccountAndMinerAddressCmd {
    async fn run(&self) -> Result<(), Error> {
        let config = APP.config();
        let _lock = config.lock_datadir()?;

        let params = config.consensus.network();
        // TCASH (PLAN-PHASE4 ZL2): TCASH Regtest is a regtest network too.
        if !crate::network::is_regtest(params.network_type()) {
            return Err(ErrorKind::Init
                .context("Command only works on a regtest wallet")
                .into());
        }

        let db = Database::open(&config).await?;
        let keystore = KeyStore::new(&config, db.clone())?;
        let mut wallet = db.handle().await?;

        match wallet.chain_height() {
            Ok(None) => Ok(()),
            Ok(Some(_)) | Err(_) => {
                Err(ErrorKind::Init.context("Command only works on a fresh wallet"))
            }
        }?;

        let seed_fps = keystore.list_seed_fingerprints().await?;
        let mut seed_fps = seed_fps.into_iter();
        match (seed_fps.next(), seed_fps.next()) {
            (None, _) => Err(ErrorKind::Init
                .context("Need to call generate-mnemonic or import-mnemonic first")
                .into()),
            (_, Some(_)) => Err(ErrorKind::Init
                .context("This regtest API is not supported with multiple seeds")
                .into()),
            (Some(seed_fp), None) => {
                // `keystore.require_backup` defaults to `false` on regtest, so this
                // normally passes. It is still checked, so that an operator who turns the
                // requirement on explicitly gets it applied here too rather than finding
                // that this command quietly ignores a policy the RPC methods enforce.
                if keystore.backup_required(&seed_fp).await? {
                    return Err(ErrorKind::Generic
                        .context(fl!("err-backup-not-confirmed"))
                        .into());
                }

                keystore.unlock_on_terminal().await?;

                let seed = keystore.decrypt_seed(&seed_fp).await?;

                // We should use the regtest block hash here, but we also know that the
                // `zcash_client_sqlite` implementation of `WalletWrite::create_account`
                // does not use the prior chain state's block hash anywhere, so we can
                // get away with faking it.
                let birthday = AccountBirthday::from_parts(
                    ChainState::empty(BlockHeight::from_u32(0), BlockHash([0; 32])),
                    None,
                );

                let (account, usk) = wallet
                    .create_account("Default account", &seed, &birthday, None)
                    .map_err(|e| {
                        ErrorKind::Generic.context(format!("Failed to generate miner address: {e}"))
                    })?;

                if miner_address_kind(&params, self.legacy_transparent)
                    == MinerAddressKind::PostQuantum
                {
                    let address = wallet
                        .with_mut(|mut db| db.tcash_pq3_generate_address(account, &seed))
                        .map_err(|e| {
                            ErrorKind::Generic
                                .context(format!("Failed to generate miner address: {e}"))
                        })?;
                    print!("{}", address.to_address().encode(&params));
                    return Ok(());
                }

                let (addr, _) = usk
                    .transparent()
                    .to_account_pubkey()
                    .derive_internal_ivk()
                    .map_err(|e| {
                        ErrorKind::Generic.context(format!("Failed to generate miner address: {e}"))
                    })?
                    .default_address();

                print!("{}", addr.encode(&params));

                Ok(())
            }
        }
    }
}

/// The kind of miner address the command hands out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MinerAddressKind {
    /// A legacy transparent (P2PKH) address.
    LegacyTransparent,
    /// A TCASH post-quantum transparent (`tcpq…`) address.
    PostQuantum,
}

/// PLAN P39: where a TCASH tool would hand out a legacy transparent address, it hands out a
/// `tcpq…` address instead; legacy transparent stays available on request. Zcash networks keep
/// upstream's legacy transparent address.
fn miner_address_kind(
    params: &crate::network::Network,
    legacy_requested: bool,
) -> MinerAddressKind {
    match params.network_type() {
        NetworkType::TcashMain | NetworkType::TcashTest | NetworkType::TcashRegtest => {
            if legacy_requested {
                MinerAddressKind::LegacyTransparent
            } else {
                MinerAddressKind::PostQuantum
            }
        }
        NetworkType::Main | NetworkType::Test | NetworkType::Regtest => {
            MinerAddressKind::LegacyTransparent
        }
    }
}

impl Runnable for GenerateAccountAndMinerAddressCmd {
    fn run(&self) {
        self.run_on_runtime();
    }
}

#[cfg(test)]
mod tests {
    use zcash_protocol::consensus::{self, TcashNetwork};

    use super::{MinerAddressKind, miner_address_kind};
    use crate::network::Network;

    /// TCASH hands out a `tcpq` miner address unless legacy transparent is requested; Zcash
    /// networks always hand out a legacy transparent address.
    #[test]
    fn tcash_miner_addresses_are_post_quantum_by_default() {
        for net in [
            TcashNetwork::Main,
            TcashNetwork::Test,
            TcashNetwork::Regtest,
        ] {
            let params = Network::Tcash(net);
            assert_eq!(
                miner_address_kind(&params, false),
                MinerAddressKind::PostQuantum
            );
            assert_eq!(
                miner_address_kind(&params, true),
                MinerAddressKind::LegacyTransparent
            );
        }
        for net in [
            consensus::Network::MainNetwork,
            consensus::Network::TestNetwork,
        ] {
            let params = Network::Consensus(net);
            for legacy in [false, true] {
                assert_eq!(
                    miner_address_kind(&params, legacy),
                    MinerAddressKind::LegacyTransparent
                );
            }
        }
    }
}
