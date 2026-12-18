//! Zero-cost integer unit newtypes so spatial, energy, hydration, mass, time,
//! and per-mille quantities cannot be accidentally mixed at compile time.
//!
//! Mixing distinct units is rejected by the Rust type checker:
//! ```compile_fail
//! use valley_core::units::{Cm, Kcal};
//! let _bad = Cm(100) + Kcal(50);
//! ```

use core::fmt;
use core::ops::{Add, AddAssign, Neg, Sub, SubAssign};

pub const MINUTES_PER_DAY: i64 = 1_440;
pub const SECONDS_PER_MINUTE: i64 = 60;

macro_rules! define_i32_unit {
    ($name:ident, $suffix:literal, $doc:literal) => {
        #[doc = $doc]
        #[repr(transparent)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name(pub i32);

        impl $name {
            pub const ZERO: Self = Self(0);

            #[inline]
            pub const fn get(self) -> i32 {
                self.0
            }

            #[inline]
            pub const fn as_i64(self) -> i64 {
                self.0 as i64
            }

            #[inline]
            pub const fn checked_add(self, rhs: Self) -> Option<Self> {
                match self.0.checked_add(rhs.0) {
                    Some(v) => Some(Self(v)),
                    None => None,
                }
            }

            #[inline]
            pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
                match self.0.checked_sub(rhs.0) {
                    Some(v) => Some(Self(v)),
                    None => None,
                }
            }

            #[inline]
            pub const fn saturating_add(self, rhs: Self) -> Self {
                Self(self.0.saturating_add(rhs.0))
            }

            #[inline]
            pub const fn saturating_sub(self, rhs: Self) -> Self {
                Self(self.0.saturating_sub(rhs.0))
            }

            #[inline]
            pub const fn scale_per_mille(self, pm: PerMille) -> Option<Self> {
                let scaled = (self.0 as i64) * (pm.0 as i64);
                let floored = scaled.div_euclid(1_000);
                if floored < (i32::MIN as i64) || floored > (i32::MAX as i64) {
                    None
                } else {
                    Some(Self(floored as i32))
                }
            }
        }

        impl Add for $name {
            type Output = Self;

            #[inline]
            fn add(self, rhs: Self) -> Self::Output {
                Self(self.0 + rhs.0)
            }
        }

        impl Sub for $name {
            type Output = Self;

            #[inline]
            fn sub(self, rhs: Self) -> Self::Output {
                Self(self.0 - rhs.0)
            }
        }

        impl AddAssign for $name {
            #[inline]
            fn add_assign(&mut self, rhs: Self) {
                self.0 += rhs.0;
            }
        }

        impl SubAssign for $name {
            #[inline]
            fn sub_assign(&mut self, rhs: Self) {
                self.0 -= rhs.0;
            }
        }

        impl Neg for $name {
            type Output = Self;

            #[inline]
            fn neg(self) -> Self::Output {
                Self(-self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", self.0, $suffix)
            }
        }
    };
}

define_i32_unit!(
    Cm,
    "cm",
    "Whole centimetres (distance, height, coordinates)."
);
define_i32_unit!(
    Kcal,
    "kcal",
    "Whole kilocalories (food, energy reserves, expenditure)."
);
define_i32_unit!(
    Ml,
    "ml",
    "Whole millilitres (water deficit, hydration intake/loss)."
);
define_i32_unit!(
    Kg,
    "kg",
    "Whole kilograms (body mass, wood, carried loads)."
);

impl Cm {
    #[inline]
    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }
}

/// A 2D coordinate on the valley plane in whole centimetres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PointCm {
    pub x: Cm,
    pub y: Cm,
}

impl PointCm {
    #[inline]
    pub const fn new(x: Cm, y: Cm) -> Self {
        Self { x, y }
    }

    #[inline]
    pub const fn distance_sq(self, other: Self) -> i64 {
        let dx = (self.x.0 as i64) - (other.x.0 as i64);
        let dy = (self.y.0 as i64) - (other.y.0 as i64);
        dx * dx + dy * dy
    }
}

/// Whole simulation minutes from run arrival (may be negative for pre-arrival birth minutes).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Minute(pub i64);

impl Minute {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn get(self) -> i64 {
        self.0
    }

    #[inline]
    pub const fn from_hours(hours: i64) -> Self {
        Self(hours * 60)
    }

    #[inline]
    pub const fn from_days(days: i64) -> Self {
        Self(days * MINUTES_PER_DAY)
    }

    #[inline]
    pub const fn day(self) -> i64 {
        self.0.div_euclid(MINUTES_PER_DAY)
    }

    #[inline]
    pub const fn minute_of_day(self) -> i64 {
        self.0.rem_euclid(MINUTES_PER_DAY)
    }

    #[inline]
    pub const fn to_seconds(self) -> Seconds {
        Seconds(self.0 * SECONDS_PER_MINUTE)
    }

    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    #[inline]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

impl Add for Minute {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl Sub for Minute {
    type Output = Self;

    #[inline]
    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl AddAssign for Minute {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl SubAssign for Minute {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl Neg for Minute {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self::Output {
        Self(-self.0)
    }
}

impl fmt::Display for Minute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}m", self.0)
    }
}

/// Whole simulation seconds (used for skill experience, drinking rates, and tool crafting).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Seconds(pub i64);

impl Seconds {
    pub const ZERO: Self = Self(0);

    #[inline]
    pub const fn get(self) -> i64 {
        self.0
    }

    #[inline]
    pub const fn from_minutes(minutes: Minute) -> Self {
        Self(minutes.0 * SECONDS_PER_MINUTE)
    }

    #[inline]
    pub const fn whole_minutes_floor(self) -> Minute {
        Minute(self.0.div_euclid(SECONDS_PER_MINUTE))
    }

    #[inline]
    pub const fn checked_add(self, rhs: Self) -> Option<Self> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    #[inline]
    pub const fn checked_sub(self, rhs: Self) -> Option<Self> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
}

impl Add for Seconds {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl Sub for Seconds {
    type Output = Self;

    #[inline]
    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl AddAssign for Seconds {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl SubAssign for Seconds {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl Neg for Seconds {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self::Output {
        Self(-self.0)
    }
}

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}s", self.0)
    }
}

/// Integer thousandths (`1_000` == 100%).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PerMille(pub i32);

impl PerMille {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(1_000);

    #[inline]
    pub const fn get(self) -> i32 {
        self.0
    }

    #[inline]
    pub const fn clamp(self, min: Self, max: Self) -> Self {
        if self.0 < min.0 {
            min
        } else if self.0 > max.0 {
            max
        } else {
            self
        }
    }

    #[inline]
    pub const fn scale_i64(self, value: i64) -> i64 {
        let product = (value as i128) * (self.0 as i128);
        product.div_euclid(1_000) as i64
    }

    #[inline]
    pub const fn scale_i32(self, value: i32) -> i32 {
        (((value as i64) * (self.0 as i64)).div_euclid(1_000)) as i32
    }
}

impl Add for PerMille {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl Sub for PerMille {
    type Output = Self;

    #[inline]
    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}

impl AddAssign for PerMille {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl SubAssign for PerMille {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl fmt::Display for PerMille {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}‰", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn newtypes_are_zero_cost() {
        assert_eq!(size_of::<Cm>(), size_of::<i32>());
        assert_eq!(size_of::<Kcal>(), size_of::<i32>());
        assert_eq!(size_of::<Ml>(), size_of::<i32>());
        assert_eq!(size_of::<Kg>(), size_of::<i32>());
        assert_eq!(size_of::<Minute>(), size_of::<i64>());
        assert_eq!(size_of::<Seconds>(), size_of::<i64>());
        assert_eq!(size_of::<PerMille>(), size_of::<i32>());
    }

    #[test]
    fn time_and_per_mille_floor_across_negatives() {
        assert_eq!(Minute(-1).day(), -1);
        assert_eq!(Minute(-1).minute_of_day(), 1_439);
        assert_eq!(Minute(-1_440).day(), -1);
        assert_eq!(Minute(-1_440).minute_of_day(), 0);
        assert_eq!(Minute::from_days(2), Minute(2_880));
        assert_eq!(Minute(3).to_seconds(), Seconds(180));
        assert_eq!(Seconds(119).whole_minutes_floor(), Minute(1));
        assert_eq!(Seconds(-1).whole_minutes_floor(), Minute(-1));
        assert_eq!(PerMille(250).scale_i64(1_000), 250);
        assert_eq!(Cm(2_000).scale_per_mille(PerMille(75)), Some(Cm(150)));
        assert_eq!(Kcal(500) + Kcal(250), Kcal(750));
        assert_eq!(Ml(600) - Ml(100), Ml(500));
        assert_eq!(Kg(60) + Kg(5), Kg(65));
    }

    #[test]
    fn point_distance_uses_i64_without_overflow() {
        let a = PointCm::new(Cm(0), Cm(0));
        let b = PointCm::new(Cm(400_000), Cm(400_000));
        assert_eq!(a.distance_sq(b), 320_000_000_000);
    }
}
