#![allow(clippy::unwrap_used)]

use anchor_lang::prelude::*;
use kamino_lending::{fraction::Fraction, utils::FractionExtra};

use crate::{
    operations::vault_operations::{self, common},
    state::VaultState,
};

fn vault_fixture() -> VaultState {
    // Minimal deterministic vault fixture for pure math tests
    let mut v = VaultState::default();
    v.token_mint_decimals = 6;
    v.shares_mint_decimals = 6;
    v.vault_admin_authority = Pubkey::new_unique();
    v.base_vault_authority = Pubkey::new_unique();
    v.token_mint = Pubkey::new_unique();
    v.token_vault = Pubkey::new_unique();
    v.token_program = Pubkey::new_unique();
    v.shares_mint = Pubkey::new_unique();
    v
}

// Helper that computes expected price S/H and checks minted/deposit ratio within 1 unit
fn assert_deposit_price_consistency(shares_issued: u64, aum_h: Fraction, user_u: u64) {
    let shares = vault_operations::common::get_shares_to_mint(aum_h, user_u, shares_issued)
        .expect("get_shares_to_mint ok");
    let tokens = vault_operations::common::compute_amount_to_deposit_from_shares_to_mint(
        shares_issued,
        aum_h,
        shares,
    );

    // Expected price is S/H
    if shares_issued == 0 {
        assert_eq!(shares, user_u);
        assert_eq!(tokens, user_u);
        return;
    }
    // Check price consistency: tokens should be at least ceil(shares*H/S) and not exceed that by more than 1
    let numerator = Fraction::from(shares) * aum_h;
    let _expected_lower = numerator
        .full_mul_int_ratio(1u64, shares_issued)
        .to_floor::<u64>();
    let expected_upper = numerator
        .full_mul_int_ratio_ceil(1u64, shares_issued)
        .to_ceil::<u64>();
    assert!(tokens >= expected_upper, "tokens {} < expected ceil {}", tokens, expected_upper);
    assert!(tokens <= expected_upper + 1, "tokens {} too above expected {}", tokens, expected_upper);

    // No-free-lunch: deposit then immediate withdraw minted shares does not exceed tokens paid
    // Post-deposit state: S' = S + shares, H' = H + tokens
    let sp = shares_issued + shares;
    let hp = aum_h + Fraction::from(tokens);
    let withdraw_immediate = common::compute_user_total_received_on_withdraw(sp, hp, shares);
    assert!(withdraw_immediate <= tokens, "immediate withdraw yields profit");
}

#[test]
fn test_group_a_deposit_price_consistency() {
    // A1: H=0.4, S=1_000_000, U in {1, 10, 1000}
    let h = Fraction::from(2u64) / Fraction::from(5u64); // 0.4
    let s = 1_000_000u64;
    for &u in &[1u64, 10, 1000] {
        assert_deposit_price_consistency(s, h, u);
    }

    // A2: H=1 exact
    let h = Fraction::from(1u64);
    for s in [1, 10, 10_000, 5_000_000] {
        for &u in &[1u64, 10, 1_000, 1_000_000] {
            assert_deposit_price_consistency(s, h, u);
        }
    }

    // A3: H=100.2 (ceil=101)
    let h = Fraction::from(1002u64) / Fraction::from(10u64); // 100.2
    for s in [1, 10, 1_000, 1_000_000] {
        for &u in &[1u64, 10, 1_000, 1_000_000] {
            assert_deposit_price_consistency(s, h, u);
        }
    }
}

#[test]
fn test_group_a_property_random() {
    use rand::{rngs::StdRng, Rng, SeedableRng};
    let mut rng = StdRng::seed_from_u64(42);
    for _ in 0..500 {
        let s = rng.gen_range(1u64..=10_000_000u64);
        let num = rng.gen_range(1u64..=10_000u64);
        let den = rng.gen_range(1u64..=10_000u64);
        let h = Fraction::from(num) / Fraction::from(den);
        let u = rng.gen_range(1u64..=1_000_000_000u64);
        assert_deposit_price_consistency(s, h, u);
    }
}

#[test]
fn test_group_b_withdraw_dos_dust_aum() {
    let mut v = vault_fixture();
    // User holds some shares; set S>0
    v.shares_issued = 10;

    // Helper to call calculate_shares_to_burn and observe panic/non-panic
    let total_supply = v.shares_issued;
    let calc = |aum: Fraction, total_supply: u64| -> std::result::Result<u64, ()> {
        let amount_to_send = Fraction::from(1u64); // any positive amount
        let number_of_shares = 1u64;
        std::panic::catch_unwind(|| {
            vault_operations::common::calculate_shares_to_burn(
                amount_to_send,
                total_supply,
                aum,
                number_of_shares,
            )
        })
        .map_err(|_| ())
    };

    // B1: AUM = 0.5 -> floor(0.5) = 0; expect panic due to denom=0
    v.token_available = 0;
    v.set_pending_fees(Fraction::from(1u64) / Fraction::from(2u64));
    let invested_total = Fraction::from(1u64); // total holdings before fees = 1
    let aum = v.compute_aum(&invested_total).unwrap(); // 0.5
    assert!(aum > Fraction::ZERO);
    assert!(calc(aum, total_supply).is_err());

    // B2: AUM = 1 exact should not panic
    v.set_pending_fees(Fraction::from(0u64));
    let invested_total = Fraction::from(1u64);
    let aum = v.compute_aum(&invested_total).unwrap();
    assert_eq!(aum, Fraction::from(1u64));
    assert!(calc(aum, total_supply).is_ok());

    // B3: AUM just below 1 should panic; after top-up to >=1 it should not panic
    v.set_pending_fees(Fraction::from(1u64) / Fraction::from(1000u64)); // 0.001
    let invested_total = Fraction::from(999u64) / Fraction::from(1000u64); // 0.999
    let aum = v.compute_aum(&invested_total).unwrap(); // 0.999 - 0.001 = 0.998
    assert!(aum < Fraction::from(1u64));
    assert!(calc(aum, total_supply).is_err());

    // top-up by 1 unit to push >=1
    common::deposit_into_vault(&mut v, 1);
    let invested_total = Fraction::from(999u64) / Fraction::from(1000u64);
    let aum = v.compute_aum(&invested_total).unwrap();
    assert!(aum >= Fraction::from(1u64));
    assert!(calc(aum, total_supply).is_ok());
}

#[test]
fn test_group_c_duplicate_reserve_insertion_logic() {
    use solana_program::pubkey::Pubkey;
    let mut v = vault_fixture();
    v.token_available = 0;
    v.shares_issued = 0;

    let reserve = Pubkey::new_unique();
    let vault_pda = Pubkey::new_unique();
    // First insert
    v.upsert_reserve_allocation(reserve, vault_pda, 1, 100, u64::MAX).unwrap();
    // Duplicate insert should update weights/caps, not create second slot
    v.upsert_reserve_allocation(reserve, vault_pda, 1, 0, u64::MAX).unwrap();
    // Ensure only one slot has this reserve and ctoken_allocation remains zero
    let idx = v.get_reserve_idx_in_allocation(&reserve).unwrap();
    assert_eq!(v.vault_allocation_strategy[idx].reserve, reserve);
    assert_eq!(v.vault_allocation_strategy[idx].ctoken_allocation, 0);

    // Remove should be blocked if nonzero ctoken_allocation
    v.vault_allocation_strategy[idx].ctoken_allocation = 10;
    let res = v.remove_reserve_from_allocation(&reserve);
    assert!(res.is_err());
}

#[test]
fn test_group_d_liveness_around_aum_zero() {
    let mut v = vault_fixture();
    v.shares_issued = 10;

    // D1: AUM=0 => compute_aum returns error if pending fees exceed holdings
    v.token_available = 0;
    v.set_pending_fees(Fraction::from(1u64));
    let invested_total = Fraction::from(0u64);
    let res = v.compute_aum(&invested_total);
    assert!(res.is_err());

    // D2: "give up pending fees" simulated by setting pending fees to 0, then small deposit
    v.set_pending_fees(Fraction::from(0u64));
    common::deposit_into_vault(&mut v, 1);
    let invested_total = Fraction::from(0u64);
    let aum = v.compute_aum(&invested_total).unwrap();
    assert_eq!(aum, Fraction::from(1u64));
}

// E-group depends on "Fraction-based denominator in withdraw burn" semantics integrated in program flow.
// We assert core helper invariants here and keep the integration scenario for on-chain tests.

