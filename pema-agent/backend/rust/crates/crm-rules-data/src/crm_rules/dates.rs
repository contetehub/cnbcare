//! Calendar-day arithmetic of the CRM rules.
//!
//! Ported 1:1 from `pema/clinic/crm_rules/dates.py`.

use chrono::{Datelike, Duration, NaiveDate};

/// Return `day + n` calendar days (`addDays(day, n)`).
pub fn add_days(day: NaiveDate, n: i64) -> NaiveDate {
    day + Duration::days(n)
}

/// Whole days from `from_day` to `to_day` (positive when `from_day` is in the past).
pub fn days_between(from_day: NaiveDate, to_day: NaiveDate) -> i64 {
    (to_day - from_day).num_days()
}

/// Whether `year` is a Gregorian leap year.
pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// The day the birthday is observed in `year` (29 February becomes 28 February in a non-leap year).
pub fn birthday_in_year(birth_date: NaiveDate, year: i32) -> NaiveDate {
    if birth_date.month() == 2 && birth_date.day() == 29 && !is_leap_year(year) {
        return NaiveDate::from_ymd_opt(year, 2, 28).expect("Feb 28 is always valid");
    }
    NaiveDate::from_ymd_opt(year, birth_date.month(), birth_date.day())
        .expect("calendar month/day is valid for the target year")
}

/// The coming birthday on or after `today`, rolling over to next year.
pub fn next_birthday(birth_date: NaiveDate, today: NaiveDate) -> NaiveDate {
    let this_year = birthday_in_year(birth_date, today.year());
    if this_year < today {
        birthday_in_year(birth_date, today.year() + 1)
    } else {
        this_year
    }
}
