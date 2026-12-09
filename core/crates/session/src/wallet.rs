//! The wallet read model `/balance` renders (Go `internal/model/billing`
//! `Balance`/`Info`). Amounts stay strings: they are the provider's own
//! rendering, and combining two currencies would mean inventing an exchange
//! rate.

/// One currency's balance (Go `billing.Info`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalletLine {
    /// `CNY` | `USD`, as the wallet reports it.
    pub currency: String,
    /// Total available (granted + topped-up), the provider's string.
    pub total: String,
    /// Unexpired promotional credit, empty when there is none.
    pub granted: String,
}

/// One wallet balance normalized for display (Go `billing.Balance`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalletReading {
    /// The provider reports the account can still serve API calls.
    pub available: bool,
    /// One entry per currency the provider returns.
    pub lines: Vec<WalletLine>,
}
