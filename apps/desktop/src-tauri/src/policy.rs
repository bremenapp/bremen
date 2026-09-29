use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    pub account: String,
    pub product: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Usage {
    pub bucket: Bucket,
    pub used_percent: f64,
    pub observed_ms: u64,
    pub resets_ms: u64,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_percent: f64,
    pub max_age_ms: u64,
    pub api_allowed: bool,
    pub api_remaining_micros: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum Billing {
    Subscription,
    Api { reserved_micros: u64 },
}

pub fn authorize(
    bucket: &Bucket,
    usage: Option<&Usage>,
    limits: &Limits,
    billing: Billing,
    now: u64,
) -> Result<(), &'static str> {
    if !limits.max_percent.is_finite() || limits.max_percent <= 0.0 || limits.max_percent > 100.0 {
        return Err("사용량 제한 설정이 올바르지 않습니다.");
    }
    if let Billing::Api { reserved_micros } = billing {
        if !limits.api_allowed {
            return Err("유료 API 사용이 허용되지 않았습니다.");
        }
        if reserved_micros == 0 || reserved_micros > limits.api_remaining_micros {
            return Err("API 비용을 예산 안에서 보장할 수 없습니다.");
        }
    }
    let usage = usage.ok_or("사용량을 확인할 수 없습니다.")?;
    if &usage.bucket != bucket {
        return Err("계정 또는 사용량 버킷이 일치하지 않습니다.");
    }
    if !usage.used_percent.is_finite() || !(0.0..=100.0).contains(&usage.used_percent) {
        return Err("사용량 값이 올바르지 않습니다.");
    }
    if usage.observed_ms > now
        || now - usage.observed_ms > limits.max_age_ms
        || now >= usage.resets_ms
    {
        return Err("사용량을 새로 조회해야 합니다.");
    }
    if usage.used_percent >= limits.max_percent {
        return Err("설정한 사용량 한도에 도달했습니다.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Bucket, Usage, Limits) {
        let bucket = Bucket {
            account: "account".into(),
            product: "fixture".into(),
            name: "weekly".into(),
        };
        let usage = Usage {
            bucket: bucket.clone(),
            used_percent: 79.9,
            observed_ms: 100,
            resets_ms: 1000,
        };
        let limits = Limits {
            max_percent: 80.0,
            max_age_ms: 30,
            api_allowed: false,
            api_remaining_micros: 100,
        };
        (bucket, usage, limits)
    }
    #[test]
    fn quota_boundary_and_invalid_numbers() {
        let (b, mut u, l) = fixture();
        for (value, allowed) in [
            (79.9, true),
            (80.0, false),
            (81.0, false),
            (f64::NAN, false),
            (f64::INFINITY, false),
            (-1.0, false),
            (101.0, false),
        ] {
            u.used_percent = value;
            assert_eq!(
                authorize(&b, Some(&u), &l, Billing::Subscription, 100).is_ok(),
                allowed
            );
        }
    }
    #[test]
    fn missing_stale_future_reset_and_wrong_identity_block() {
        let (b, u, l) = fixture();
        assert!(authorize(&b, None, &l, Billing::Subscription, 100).is_err());
        for now in [99, 131, 1000] {
            assert!(authorize(&b, Some(&u), &l, Billing::Subscription, now).is_err());
        }
        for field in 0..3 {
            let mut wrong = b.clone();
            match field {
                0 => wrong.account.push('x'),
                1 => wrong.product.push('x'),
                _ => wrong.name.push('x'),
            }
            assert!(authorize(&wrong, Some(&u), &l, Billing::Subscription, 100).is_err());
        }
    }
    #[test]
    fn paid_calls_need_permission_and_a_bounded_reservation() {
        let (b, u, mut l) = fixture();
        assert!(authorize(&b, Some(&u), &l, Billing::Api { reserved_micros: 1 }, 100).is_err());
        l.api_allowed = true;
        for cost in [0, 101] {
            assert!(authorize(
                &b,
                Some(&u),
                &l,
                Billing::Api {
                    reserved_micros: cost
                },
                100
            )
            .is_err());
        }
        assert!(authorize(
            &b,
            Some(&u),
            &l,
            Billing::Api {
                reserved_micros: 100
            },
            100
        )
        .is_ok());
    }
}
