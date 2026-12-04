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

#[cfg(test)]
#[path = "percentile_tests.rs"]
mod tests;
