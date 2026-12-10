//! The nearest-rank percentile of a list of measures, which builds' reports
//! and bookings read from the runs they record.

/// The value at <percent> of <sorted>, by nearest rank: the smallest value
/// that at least <percent> percent of the values reach or stay under.
/// <sorted> must not be empty.
pub fn percentile<T: Copy>(sorted: &[T], percent: usize) -> T {
    let rank = (sorted.len() * percent)
        .div_ceil(100)
        .clamp(1, sorted.len());
    sorted[rank - 1]
}

/// The median of <times>, which it sorts: the middle value, or the mean of
/// the two middle values rounded, and 0 for none.
pub fn median_of(times: &mut [u64]) -> u64 {
    times.sort_unstable();
    match times.len() {
        0 => 0,
        n if n % 2 == 1 => times[n / 2],
        n => ((times[n / 2 - 1] + times[n / 2]) as f64 / 2.0).round() as u64,
    }
}

#[cfg(test)]
#[path = "percentile_tests.rs"]
mod tests;
