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

pub struct QuotaRule {
    pub bucket: Bucket,
    pub limits: Limits,
}

/// Every applicable window must be present and pass its own policy.
pub fn authorize_all(
    rules: &[QuotaRule],
    usage: &[Usage],
    billing: Billing,
    now: u64,
) -> Result<(), String> {
    if rules.is_empty() {
        return Err("적용할 사용량 구간을 확인할 수 없습니다.".into());
    }
    for rule in rules {
        let mut matches = usage.iter().filter(|value| value.bucket == rule.bucket);
        let snapshot = matches.next();
        if matches.next().is_some() {
            return Err(format!("{} 사용량이 중복됐습니다.", rule.bucket.name));
        }
        authorize(&rule.bucket, snapshot, &rule.limits, billing, now)
            .map_err(|reason| format!("{}: {reason}", rule.bucket.name))?;
    }
    Ok(())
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

    #[test]
    fn all_windows_must_pass_and_one_reset_does_not_clear_the_other() {
        let (weekly, weekly_usage, weekly_limits) = fixture();
        let mut short = weekly.clone();
        short.name = "5h".into();
        let mut short_usage = weekly_usage.clone();
        short_usage.bucket = short.clone();
        let mut short_limits = weekly_limits.clone();
        short_limits.max_percent = 90.0;
        let rules = [
            QuotaRule {
                bucket: short,
                limits: short_limits,
            },
            QuotaRule {
                bucket: weekly,
                limits: weekly_limits,
            },
        ];
        let mut snapshots = [short_usage, weekly_usage];
        assert!(authorize_all(&rules, &snapshots, Billing::Subscription, 100).is_ok());
        snapshots[0].used_percent = 90.0;
        assert!(
            authorize_all(&rules, &snapshots, Billing::Subscription, 100)
                .unwrap_err()
                .starts_with("5h:")
        );
        snapshots[0].used_percent = 10.0;
        snapshots[1].used_percent = 80.0;
        assert!(
            authorize_all(&rules, &snapshots, Billing::Subscription, 100)
                .unwrap_err()
                .starts_with("weekly:")
        );
        // A fresh short-window observation cannot override a blocked weekly window.
        snapshots[0].resets_ms = 2000;
        assert!(authorize_all(&rules, &snapshots, Billing::Subscription, 100).is_err());
        snapshots[1].used_percent = 10.0;
        assert!(authorize_all(&rules, &snapshots, Billing::Subscription, 100).is_ok());
        assert!(authorize_all(&rules, &snapshots[..1], Billing::Subscription, 100).is_err());
        snapshots[1].observed_ms = 0;
        assert!(authorize_all(&rules, &snapshots, Billing::Subscription, 100).is_err());
        snapshots[1].observed_ms = 100;
        snapshots[0].resets_ms = 100;
        assert!(authorize_all(&rules, &snapshots, Billing::Subscription, 100).is_err());
        assert!(authorize_all(&[], &[], Billing::Subscription, 100).is_err());
        assert!(
            authorize_all(&rules, &snapshots, Billing::Api { reserved_micros: 1 }, 100).is_err()
        );
    }
}
