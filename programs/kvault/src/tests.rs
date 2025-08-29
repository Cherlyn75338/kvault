#![allow(clippy::float_cmp)]

use crate::{
    operations::vault_operations::common as common_ops,
    state::VaultState,
};
use kamino_lending::{fraction::Fraction, utils::FractionExtra, Reserve};

fn frac_from_decimal_bps(bps: u64) -> Fraction {
    // 1 bps = 0.0001
    Fraction::from_bps(bps)
}

fn frac_const_whole_and_bps(whole: u64, bps: u64) -> Fraction {
    Fraction::from(whole) + Fraction::from_bps(bps)
}

#[test]
fn low_aum_withdraw_dos_panics_on_floor_zero_denominator() {
    // Simulate: S > 0, H = 0.4; attempt burn calculation
    let total_supply: u64 = 1_000; // S
    let amount_to_send_to_user = Fraction::from(1u64); // some positive entitlement
    let total_sum = frac_from_decimal_bps(4000); // H = 0.4
    let number_of_shares: u64 = 100;

    // total_sum.to_floor::<u64>() == 0, which is used as denominator -> should panic/div-by-zero
    let res = std::panic::catch_unwind(|| {
        let _ = common_ops::calculate_shares_to_burn(
            amount_to_send_to_user,
            total_supply,
            total_sum,
            number_of_shares,
        );
    });
    assert!(res.is_err(), "expected panic when total_sum.floor() == 0");
}

#[test]
fn low_aum_withdraw_succeeds_when_aum_above_one() {
    let total_supply: u64 = 1_000; // S
    let amount_to_send_to_user = Fraction::from(1u64);
    let total_sum = frac_const_whole_and_bps(1, 0); // H = 1.0
    let number_of_shares: u64 = 100;

    let shares_to_burn = common_ops::calculate_shares_to_burn(
        amount_to_send_to_user,
        total_supply,
        total_sum,
        number_of_shares,
    );
    assert!(shares_to_burn > 0 && shares_to_burn <= number_of_shares);
}

#[test]
fn deposit_price_consistency_various_aum() {
    let scenarios: &[(Fraction, &str)] = &[
        (frac_from_decimal_bps(4000), "H=0.4"),
        (frac_const_whole_and_bps(1, 0), "H=1.0"),
        (frac_const_whole_and_bps(100, 2000), "H=100.2"),
    ];

    let shares_issued_s: u64 = 50_000_000_000; // large S
    let user_u: u64 = 1_234_567; // user tokens

    for (holdings_aum_h, label) in scenarios.iter().cloned() {
        let shares_to_mint = common_ops::get_shares_to_mint(holdings_aum_h, user_u, shares_issued_s)
            .expect("mint should not error in these scenarios");
        assert!(shares_to_mint > 0, "{}: minted shares should be > 0", label);

        let user_tokens_to_deposit = common_ops::compute_amount_to_deposit_from_shares_to_mint(
            shares_issued_s,
            holdings_aum_h,
            shares_to_mint,
        );
        assert!(user_tokens_to_deposit <= user_u, "{}: no over-deposit", label);

        // Effective price ~= H/S within rounding; compare tokens/share to H/S
        let effective_price_num = Fraction::from(user_tokens_to_deposit);
        let effective_price_den = shares_to_mint.max(1);
        let effective_price = effective_price_num
            .full_mul_int_ratio(1u64, effective_price_den)
            .to_floor::<u64>();

        // Expected price floor(H/S)
        let expected_price_floor = holdings_aum_h
            .full_mul_int_ratio(1u64, shares_issued_s)
            .to_floor::<u64>();

        assert!(
            effective_price >= expected_price_floor.saturating_sub(1),
            "{}: price too low",
            label
        );

        // Immediate withdraw should not exceed user's original spend
        let received = common_ops::compute_user_total_received_on_withdraw(
            shares_issued_s + shares_to_mint,
            holdings_aum_h + Fraction::from(user_tokens_to_deposit),
            shares_to_mint,
        );
        assert!(received <= user_u, "{}: no free profit on round-trip", label);
    }
}

#[test]
fn aum_one_with_large_s_deposit_withdraw_alignment() {
    let mut vault = VaultState::default();
    vault.shares_issued = 1_000_000_000_000; // S = 1e12
    vault.token_available = 0;

    let h = Fraction::from(1u64); // H = 1
    let u: u64 = 123_456;

    // Deposit math
    let minted = common_ops::get_shares_to_mint(h, u, vault.shares_issued).unwrap();
    assert!(minted > 0);
    let deposit_tokens = common_ops::compute_amount_to_deposit_from_shares_to_mint(
        vault.shares_issued,
        h,
        minted,
    );
    assert!(deposit_tokens <= u);

    // Update local view like handler does
    vault.token_available += deposit_tokens;
    vault.shares_issued += minted;

    // Immediate withdraw theoretical burn
    let total_sum = h + Fraction::from(deposit_tokens);
    let amount_to_send = Fraction::from(
        common_ops::compute_user_total_received_on_withdraw(
            vault.shares_issued,
            total_sum,
            minted,
        ),
    );
    let to_burn = common_ops::calculate_shares_to_burn(
        amount_to_send,
        vault.shares_issued,
        total_sum,
        minted,
    );
    // With perfect alignment, burn should be <= minted (often equal)
    assert!(to_burn > 0 && to_burn <= minted);
}

#[test]
fn duplicate_reserve_slot_first_only_allocation_updates() {
    use solana_program::pubkey::Pubkey;

    let mut vault = VaultState::default();
    let reserve = Pubkey::new_unique();

    // Prepare two identical reserve slots
    vault.vault_allocation_strategy[0].reserve = reserve;
    vault.vault_allocation_strategy[0].ctoken_allocation = 10;
    vault.vault_allocation_strategy[1].reserve = reserve;
    vault.vault_allocation_strategy[1].ctoken_allocation = 20;

    // Update via API; should hit the first matching slot only
    common_ops::deposit_into_vault_allocation(&mut vault, 5, &reserve).unwrap();

    assert_eq!(vault.vault_allocation_strategy[0].ctoken_allocation, 15);
    assert_eq!(vault.vault_allocation_strategy[1].ctoken_allocation, 20);
}

#[test]
fn recovery_ops_aum_zero_then_give_up_fees_restores() {
    use crate::operations::vault_operations;

    let mut vault = VaultState::default();
    // No reserves configured; holdings() will only consider available
    vault.shares_issued = 10; // nonzero to trigger deposit path AUM guard
    vault.token_available = 1_000;
    vault.set_pending_fees(Fraction::from(vault.token_available)); // AUM = 0

    // Deposit should fail because holdings_aum == 0 and shares_issued != 0
    let err = common_ops::get_shares_to_mint(
        vault.compute_aum(&Fraction::ZERO).unwrap_or(Fraction::ZERO),
        100,
        vault.shares_issued,
    )
    .unwrap_err();
    assert_eq!(format!("{}", err), format!("{}", crate::KaminoVaultError::VaultAUMZero));

    // Withdraw path: compute_aum() == 0, so require! fails with VaultAUMZero; we simulate by calling compute_aum directly here
    let aum = vault.compute_aum(&Fraction::ZERO).unwrap_err();
    assert_eq!(format!("{}", aum), format!("{}", crate::KaminoVaultError::AUMBelowPendingFees));

    // Now admin gives up pending fees fully to restore liveness
    // Reserves iterator empty; slot/timestamp arbitrary
    vault_operations::give_up_pending_fee::<kamino_lending::utils::FatAccountLoader<Reserve>>(
        &mut vault,
        std::iter::empty(),
        0,
        1,
        vault.token_available,
    )
    .unwrap();

    // After, AUM should be > 0
    let aum_after = vault.compute_aum(&Fraction::ZERO).unwrap();
    assert!(aum_after > Fraction::ZERO);
}

