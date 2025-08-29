use std::panic;

use kamino_lending::{fraction::Fraction, utils::FractionExtra};
use kamino_vault::operations::vault_operations::common::{
    calculate_shares_to_burn,
    compute_amount_to_deposit_from_shares_to_mint,
    compute_user_total_received_on_withdraw,
    get_shares_to_mint,
};
use kamino_vault::state::VaultState;

fn frac_from_tokens_and_bps(tokens: u64, bps: u64) -> Fraction {
    Fraction::from(tokens) + Fraction::from_bps(bps)
}

#[test]
fn low_aum_withdraw_denom_zero_panics_or_errors() {
    // S > 0, H = 0.4
    let s_total_shares: u64 = 100_000;
    let h_aum: Fraction = Fraction::from_bps(4000); // 0.4

    // Simulate wanting to send user a positive amount (e.g., 1 token)
    let amount_to_send = Fraction::from(1u64);
    let number_of_shares_requested: u64 = 10;

    // Current implementation floors H in the denominator; floor(0.4) == 0.
    // Expect a panic (division-by-zero) or an error path depending on the math backend.
    let result = panic::catch_unwind(|| {
        let _ = calculate_shares_to_burn(
            amount_to_send,
            s_total_shares,
            h_aum,
            number_of_shares_requested,
        );
    });

    assert!(
        result.is_err(),
        "Expected calculate_shares_to_burn to fail when total_sum.floor() == 0"
    );

    // Increase H > 1; retry should not panic
    let h_gt_one = frac_from_tokens_and_bps(1, 2000); // 1.2
    let ok = panic::catch_unwind(|| {
        let burned = calculate_shares_to_burn(
            amount_to_send,
            s_total_shares,
            h_gt_one,
            number_of_shares_requested,
        );
        assert!(burned <= number_of_shares_requested);
    });
    assert!(ok.is_ok());
}

#[test]
fn deposit_price_consistency_and_no_free_profit() {
    // Test H in {0.4, 1.0, 100.2}
    let cases = [
        Fraction::from_bps(4000),                 // 0.4
        Fraction::from(1u64),                      // 1.0
        frac_from_tokens_and_bps(100, 2000),       // 100.2
    ];

    let s_total_shares: u64 = 1_000_000_000_000; // large S
    let u_user_tokens: u64 = 10_000;             // user max tokens

    for h in cases {        
        // shares_to_mint based on current AUM and supply
        let shares_to_mint = get_shares_to_mint(h, u_user_tokens, s_total_shares)
            .expect("mint calculation should not error for H>0");
        assert!(shares_to_mint > 0, "expected minted shares > 0");

        // tokens actually consumed by the deposit path
        let user_tokens_to_deposit = compute_amount_to_deposit_from_shares_to_mint(
            s_total_shares,
            h,
            shares_to_mint,
        );
        assert!(user_tokens_to_deposit <= u_user_tokens);

        // Effective price should satisfy H * minted <= S * deposit < H * minted + S
        let left = h * Fraction::from(shares_to_mint);
        let right = Fraction::from(user_tokens_to_deposit) * Fraction::from(s_total_shares);
        assert!(left <= right, "price lower bound violated");
        assert!(
            right < left + Fraction::from(s_total_shares),
            "price upper bound violated"
        );

        // Immediate withdraw of the freshly minted shares should not yield free profit
        let aum_after = h + Fraction::from(user_tokens_to_deposit);
        let shares_after = s_total_shares + shares_to_mint;
        let immediate_withdraw = compute_user_total_received_on_withdraw(
            shares_after,
            aum_after,
            shares_to_mint,
        );
        assert!(
            immediate_withdraw <= user_tokens_to_deposit,
            "free profit detected: withdraw={} deposit={}",
            immediate_withdraw,
            user_tokens_to_deposit
        );
    }
}

#[test]
fn aum_one_with_large_s_sequences_align() {
    let s_total_shares: u64 = 1_000_000_000_000; // 1e12
    let h_aum = Fraction::from(1u64); // AUM = 1
    let u_user_tokens: u64 = 1; // small to avoid overflow

    let shares_to_mint = get_shares_to_mint(h_aum, u_user_tokens, s_total_shares)
        .expect("mint calculation should not error for H=1");
    assert_eq!(shares_to_mint, s_total_shares, "with H=1 and U=1, minted should equal S");

    let user_tokens_to_deposit = compute_amount_to_deposit_from_shares_to_mint(
        s_total_shares,
        h_aum,
        shares_to_mint,
    );
    assert_eq!(user_tokens_to_deposit, 1);

    let aum_after = h_aum + Fraction::from(user_tokens_to_deposit); // 2
    let shares_after = s_total_shares + shares_to_mint; // 2S

    // Immediate withdraw of all minted shares returns exactly the deposited amount
    let withdraw_amount = compute_user_total_received_on_withdraw(
        shares_after,
        aum_after,
        shares_to_mint,
    );
    assert_eq!(withdraw_amount, user_tokens_to_deposit);

    // Shares to burn should align with minted shares
    let shares_to_burn = calculate_shares_to_burn(
        Fraction::from(withdraw_amount),
        shares_after,
        aum_after,
        shares_to_mint,
    );
    assert_eq!(shares_to_burn, shares_to_mint);
}

#[test]
fn duplicate_reserve_slot_insertion_updates_single_slot() {
    use anchor_lang::prelude::Pubkey;
    use kamino_vault::state::VaultAllocation;

    let mut vault = VaultState::default();
    // Minimal required fields for validate() aren't needed, we only touch allocation API

    let reserve = Pubkey::new_unique();
    let ctoken_vault = Pubkey::new_unique();
    let bump = 1u64;

    // First insertion
    vault
        .upsert_reserve_allocation(reserve, ctoken_vault, bump, 1, 10)
        .expect("upsert 1");

    assert_eq!(vault.get_reserves_count(), 1);

    // Second insertion of the same reserve should update the first slot, not create another
    vault
        .upsert_reserve_allocation(reserve, ctoken_vault, bump, 2, 20)
        .expect("upsert 2");

    assert_eq!(vault.get_reserves_count(), 1);

    let idx = vault
        .get_reserve_idx_in_allocation(&reserve)
        .expect("reserve present");
    let alloc: &VaultAllocation = vault.get_reserve_allocation_mut(idx).unwrap();
    assert_eq!(alloc.target_allocation_weight, 2);
    assert_eq!(alloc.token_allocation_cap, 20);
}

#[test]
fn recovery_ops_aum_zero_deposit_guard_and_recovery() {
    // Prepare vault accounting with AUM = 0 and S > 0
    let s_total_shares: u64 = 1_000;
    let h_aum_zero = Fraction::from(1u64) - Fraction::from(1u64); // 0
    let u_user_tokens: u64 = 100;

    // Deposit guard should fire when S>0 and AUM==0
    let err = get_shares_to_mint(h_aum_zero, u_user_tokens, s_total_shares)
        .expect_err("deposit should be guarded at AUM==0 with S>0");
    let err_str = format!("{err:?}");
    assert!(err_str.contains("VaultAUMZero"));

    // Recovery: simulate admin giving up pending fees so AUM > 0, then deposit works
    // We simulate by setting H to a positive value and reusing the same S
    let h_after_recovery = Fraction::from_bps(5000); // 0.5
    let shares_to_mint = get_shares_to_mint(h_after_recovery, u_user_tokens, s_total_shares)
        .expect("deposit should succeed after recovery");
    assert!(shares_to_mint > 0);
}

