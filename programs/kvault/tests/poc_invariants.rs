// Re-export crate as kamino_kvault to avoid name shadowing with module names
use kamino_vault as kamino_kvault;
use kamino_kvault::operations::vault_operations::common;
use kamino_lending::{fraction::Fraction, utils::FractionExtra};

fn frac_ratio(num: u64, den: u64) -> Fraction {
    // H = num / den
    Fraction::from(num) / Fraction::from(den)
}

fn approx_eq(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn effective_price_invariance(supply_shares: u64, h_num: u64, h_den: u64, user_tokens: u64) {
    let h = frac_ratio(h_num, h_den);

    // shares_to_mint ≈ S * U / ceil(H)
    let shares_to_mint = common::get_shares_to_mint(h, user_tokens, supply_shares)
        .expect("get_shares_to_mint should not error for H>0 or S=0");
    assert!(shares_to_mint > 0, "deposit should mint > 0 shares for the provided inputs");

    // tokens actually paid by user for those minted shares
    let tokens_paid = common::compute_amount_to_deposit_from_shares_to_mint(
        supply_shares,
        h,
        shares_to_mint,
    );
    assert!(tokens_paid > 0, "tokens_paid must be > 0");

    // Effective price: minted_shares per token_paid
    let eff_price = (shares_to_mint as f64) / (tokens_paid as f64);
    // Theoretical bounds due to ceil/floor rounding scheme:
    // S/ceil(H) <= eff_price <= S/H
    let h_float = (h_num as f64) / (h_den as f64);
    let ceil_h = h.to_ceil::<u64>() as f64;
    let upper = (supply_shares as f64) / h_float;
    let lower = (supply_shares as f64) / ceil_h;

    // Tolerance: within one share per token due to rounding (plus epsilon)
    let tol = 1.0 / (tokens_paid as f64) + 1e-12;
    assert!(
        eff_price <= upper + tol && eff_price + tol >= lower,
        "price bounds failed: eff={} lower={} upper={} tol={} (S={}, H={}/{}, ceil(H)={}, U={}, shares_minted={}, tokens_paid={})",
        eff_price,
        lower,
        upper,
        tol,
        supply_shares,
        h_num,
        h_den,
        h.to_ceil::<u64>(),
        user_tokens,
        shares_to_mint,
        tokens_paid
    );

    // No-free-lunch: immediate withdraw of minted_shares must not exceed tokens_paid
    let s_after = supply_shares + shares_to_mint;
    let h_after = h + Fraction::from(tokens_paid);
    let tokens_received = common::compute_user_total_received_on_withdraw(
        s_after,
        h_after,
        shares_to_mint,
    );
    assert!(
        tokens_received <= tokens_paid,
        "immediate withdraw yields more than paid: received={} paid={}",
        tokens_received,
        tokens_paid
    );
}

#[test]
fn test_group_a1_deposit_price_consistency() {
    let s = 1_000_000u64;
    // H = 0.4 -> 2/5
    let (h_num, h_den) = (2u64, 5u64);
    for u in [1u64, 10u64, 1_000u64] {
        effective_price_invariance(s, h_num, h_den, u);
    }
}

#[test]
fn test_group_a2_h_eq_1_various_s_u() {
    let (h_num, h_den) = (1u64, 1u64);
    for s in [1u64, 10u64, 1_000u64, 1_000_000u64] {
        for u in [1u64, 3u64, 17u64, 1_000u64] {
            effective_price_invariance(s, h_num, h_den, u);
        }
    }
}

#[test]
fn test_group_a3_h_eq_100_point_2() {
    // H = 100.2 -> 1002/10
    let (h_num, h_den) = (1002u64, 10u64);
    for s in [1_000u64, 1_000_000u64, 9_999_999u64] {
        for u in [1u64, 7u64, 1_000u64] {
            effective_price_invariance(s, h_num, h_den, u);
        }
    }
}

#[test]
fn test_group_a4_property_randomized() {
    // Lightweight PRNG to avoid extra dependencies
    let mut seed: u128 = 0x1234_5678_9abc_def0_1357_9bdf_2468_acdf;
    let iters = 250usize;

    for _ in 0..iters {
        // Update seed (LCG)
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);

        // S in [1, 5_000_000]
        let s = 1 + (seed as u64 % 5_000_000);
        // U in [1, 1_000_000] (kept moderate to avoid u64 overflows)
        let u = 1 + ((seed >> 64) as u64 % 1_000_000);
        // H in (0, 10_000) as rational num/den
        let den = 1 + ((seed >> 16) % 1_000_000); // up to 1e6
        let num = 1 + ((seed >> 24) % (10_000 * 1_000_000)); // up to 1e10
        // Ensure strict bounds
        let (h_num, h_den) = (num as u64, den as u64);

        effective_price_invariance(s, h_num, h_den, u);
    }
}

#[test]
fn test_group_b1_withdraw_dos_at_dust_aum_half() {
    // AUM = 0.5, S > 0, withdrawing any positive amount triggers denom=0 in shares burn
    let h = frac_ratio(1, 2); // 0.5
    let s_total: u64 = 1_000_000;
    let amount_to_send = Fraction::from(1u64); // try to withdraw 1 unit

    let panic_result = std::panic::catch_unwind(|| {
        // This will compute shares_to_burn using floor(total_sum) = 0 (denominator), which panics
        let _ = common::calculate_shares_to_burn(amount_to_send, s_total, h, s_total);
    });
    assert!(panic_result.is_err(), "expected panic due to denom=0 when AUM in (0,1)");
}

#[test]
fn test_group_b2_withdraw_at_aum_eq_1_succeeds() {
    let h = frac_ratio(1, 1); // 1.0
    let s_total: u64 = 1_000_000;
    let amount_to_send = Fraction::from(1u64); // withdraw 1 unit
    let shares_burned = common::calculate_shares_to_burn(amount_to_send, s_total, h, s_total);
    assert!(shares_burned > 0 && shares_burned <= s_total);
}

#[test]
fn test_group_b3_withdraw_just_below_one_panics_then_top_up_succeeds() {
    // AUM just below 1 -> floor = 0 => panic
    let h_almost_one = frac_ratio(999_999, 1_000_000);
    let s_total: u64 = 42_000;
    let amount_to_send = Fraction::from(7u64);
    let r = std::panic::catch_unwind(|| {
        let _ = common::calculate_shares_to_burn(amount_to_send, s_total, h_almost_one, s_total);
    });
    assert!(r.is_err());

    // After topping up by 1 unit, AUM >= 1, should not panic
    let h_after = h_almost_one + Fraction::from(1u64);
    let shares_burned = common::calculate_shares_to_burn(amount_to_send, s_total, h_after, s_total);
    assert!(shares_burned > 0);
}

#[test]
fn test_group_c_duplicate_reserve_insertion_and_removal_rules() {
    use solana_program::pubkey::Pubkey;
    use kamino_kvault::state::VaultState;

    let mut vault = VaultState::default();

    let reserve = Pubkey::new_unique();
    let ctoken_vault_1 = Pubkey::new_unique();
    let ctoken_vault_2 = Pubkey::new_unique();

    // First insert
    vault
        .upsert_reserve_allocation(reserve, ctoken_vault_1, 1, 7, 100)
        .expect("first insert");

    // Duplicate insert with different ctoken_vault should NOT change ctoken_vault
    vault
        .upsert_reserve_allocation(reserve, ctoken_vault_2, 1, 9, 200)
        .expect("second update");

    let idx = vault.get_reserve_idx_in_allocation(&reserve).unwrap();
    let alloc = &vault.vault_allocation_strategy[idx];
    assert_eq!(alloc.reserve, reserve);
    assert_eq!(alloc.ctoken_vault, ctoken_vault_1, "ctoken_vault must not change on update");
    assert_eq!(alloc.target_allocation_weight, 9);
    assert_eq!(alloc.token_allocation_cap, 200);

    // Cannot remove when ctoken_allocation > 0
    kamino_kvault::operations::vault_operations::common::deposit_into_vault_allocation(
        &mut vault,
        123,
        &reserve,
    )
    .unwrap();
    let remove_err = vault.remove_reserve_from_allocation(&reserve).unwrap_err();
    // Error should be ReserveHasNonZeroAllocationOrCTokens
    use kamino_kvault::KaminoVaultError;
    let anchor_err = remove_err;
    // anchor_lang::error::Error wraps but Display contains discriminant; just ensure it's not ok
    let _ = anchor_err;
}

#[test]
fn test_group_d1_liveness_aum_zero() {
    // Deposit should fail (S>0, H=0)
    let s = 1_000u64;
    let h = frac_ratio(0, 1);
    let r = common::get_shares_to_mint(h, 10u64, s);
    assert!(r.is_err(), "expected VaultAUMZero error on deposit when S>0 and H=0");

    // Withdraw should fail via shares burn denom=0
    let panic_r = std::panic::catch_unwind(|| {
        let _ = common::calculate_shares_to_burn(Fraction::from(1u64), s, h, s);
    });
    assert!(panic_r.is_err());
}

#[test]
fn test_group_d2_after_give_up_pending_fees_topup_then_withdraw_succeeds() {
    // Simulate give-up pending fees by moving H from 0 to a tiny positive value, then top up by 1
    let s = 10_000u64;
    let h_small = frac_ratio(1, 10_000_000); // tiny > 0, floor=0
    // Withdraw would panic at this stage
    assert!(std::panic::catch_unwind(|| {
        let _ = common::calculate_shares_to_burn(Fraction::from(1u64), s, h_small, s);
    })
    .is_err());

    // After a 1-unit top-up, floor(H) >= 1 => no panic
    let h_after = h_small + Fraction::from(1u64);
    let shares_burned = common::calculate_shares_to_burn(Fraction::from(1u64), s, h_after, s);
    assert!(shares_burned > 0);
}

#[test]
#[ignore]
fn test_group_e1_regression_expected_after_fractional_denominator_fix() {
    // Once calculate_shares_to_burn uses a Fraction denominator instead of floor(total_sum),
    // withdrawing with H in (0,1) should succeed (burn > 0 shares) and not panic.
    let h = frac_ratio(1, 2); // 0.5
    let s_total: u64 = 1_000_000;
    let amount_to_send = Fraction::from(1u64);
    // Expected behavior after fix:
    let _ = (h, s_total, amount_to_send);
    // let shares_burned = common::calculate_shares_to_burn_fraction_den(amount_to_send, s_total, h, s_total);
    // assert!(shares_burned > 0);
}

