//! Days for the rules on the clock, as [`LocalTime::day`](crate::proc::LocalTime) writes
//! them: the year and the day in it, `2026359`. Pure.

/// The days before each month of a year that is no leap year.
const BEFORE: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];

fn leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

/// The day in the year the 1st of `month` (from 1) is, from 0. The 13th month is the
/// next year's first.
fn first_of(year: u32, month: u32) -> u32 {
    let after_february = u32::from(leap(year) && month > 2);
    let before = month.checked_sub(1).and_then(|m| BEFORE.get(m as usize));
    before.map_or(365, |b| *b) + after_february
}

/// `2026-12-25`, or `None` for what is no day.
pub fn parse(text: &str) -> Option<u32> {
    let mut parts = text.splitn(3, '-').map(|p| p.parse::<u32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let real = (1970..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=first_of(year, month + 1) - first_of(year, month)).contains(&day);
    real.then(|| year * 1000 + first_of(year, month) + day - 1)
}

/// The number of the week `day` is in, from Monday, over the years.
pub fn week(day: u32) -> i64 {
    let (year, in_year) = (i64::from(day / 1000), i64::from(day % 1000));
    let past = year - 1;
    let days = past * 365 + past / 4 - past / 100 + past / 400 + in_year;
    // The first of January of the year 1 was a Monday.
    days / 7
}

/// The day of its month, and how many days that month has.
fn in_month(day: u32) -> (u32, u32) {
    let (year, in_year) = (day / 1000, day % 1000);
    let month = (1..=12).rev().find(|m| first_of(year, *m) <= in_year);
    let month = month.unwrap_or(1);
    let first = first_of(year, month);
    (in_year - first + 1, first_of(year, month + 1) - first)
}

/// Whether `day` is the `nth` of its month, or the last one in a month that is shorter.
/// 0 is the last day from Monday to Friday; `weekday` counts from Sunday.
pub fn is_nth(day: u32, weekday: u8, nth: u8) -> bool {
    let (is, last) = in_month(day);
    if nth > 0 {
        return is == u32::from(nth).min(last);
    }
    match weekday {
        0 | 6 => false,
        // A Friday with only a weekend after it in this month.
        5 => last - is < 3,
        _ => is == last,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_a_day_of_the_year() {
        assert_eq!(parse("2026-01-01"), Some(2_026_000));
        assert_eq!(parse("2026-12-31"), Some(2_026_364));
        assert_eq!(parse("2028-12-31"), Some(2_028_365));
        assert_eq!(parse("2028-02-29"), Some(2_028_059));
        for no in [
            "2026-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-01-00",
            "",
            "2026-1",
        ] {
            assert_eq!(parse(no), None, "{no}");
        }
    }

    #[test]
    fn a_week_runs_from_monday_and_over_the_new_year() {
        let of = |s| week(parse(s).unwrap());
        // A Monday, its Sunday, and the Monday after.
        assert_eq!(of("2026-12-28"), of("2027-01-03"));
        assert_eq!(of("2026-12-28") + 1, of("2027-01-04"));
        assert_eq!(of("2028-02-28") + 1, of("2028-03-06"));
    }

    #[test]
    fn a_day_of_the_month_exists_in_every_month() {
        let is = |s, weekday, nth| is_nth(parse(s).unwrap(), weekday, nth);
        assert!(is("2027-01-31", 0, 31));
        assert!(is("2027-02-28", 0, 31) && !is("2027-02-27", 6, 31));
        assert!(is("2028-02-29", 2, 30) && !is("2028-02-28", 1, 30));
        assert!(is("2027-03-01", 1, 1));
        // The last of January 2027 is a Sunday.
        assert!(is("2027-01-29", 5, 0));
        assert!(!is("2027-01-22", 5, 0) && !is("2027-01-31", 0, 0));
        // And of March a Wednesday.
        assert!(is("2027-03-31", 3, 0) && !is("2027-03-26", 5, 0));
    }
}
