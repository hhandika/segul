//! Statistics for a vector of values and genomic sequences
use std::cmp::Reverse;

/// Common statistics for a vector of values
/// Mean, median, quartiles, min, max, and stdev
///
/// # Example
/// ```
/// use assert_approx_eq::assert_approx_eq;
///
/// use segul_core::stats::common::CommonStats;
///
/// let values = vec![1, 2, 3, 4, 5];
/// let mut stats = CommonStats::new();
/// stats.calculate(&values);
///
/// assert_eq!(stats.sum, 15);
/// assert_eq!(stats.mean, 3.0);
/// assert_eq!(stats.median, 3.0);
/// assert_eq!(stats.min, 1);
/// assert_eq!(stats.max, 5);
/// assert_approx_eq!(stats.stdev, 1.58, 2f64);
/// ```
pub struct CommonStats {
    pub sum: usize,
    pub mean: f64,
    pub median: f64,
    /// First quartile, interpolated between the closest values.
    pub q1: f64,
    /// Third quartile, interpolated between the closest values.
    pub q3: f64,
    pub min: usize,
    pub max: usize,
    pub stdev: f64,
}

impl Default for CommonStats {
    fn default() -> Self {
        Self::new()
    }
}

impl CommonStats {
    /// Create a new instance of CommonStats
    pub fn new() -> Self {
        Self {
            sum: 0,
            mean: 0.0,
            median: 0.0,
            q1: 0.0,
            q3: 0.0,
            min: 0,
            max: 0,
            stdev: 0.0,
        }
    }

    /// Calculate the common statistics. All stay zero for no values.
    pub fn calculate(&mut self, values: &[usize]) {
        if values.is_empty() {
            return;
        }
        self.sum(values);
        self.mean(values);
        self.quartiles(values);
        self.min(values);
        self.max(values);
        self.stdev(values);
    }

    fn sum(&mut self, values: &[usize]) {
        self.sum = values.iter().sum();
    }

    fn min(&mut self, values: &[usize]) {
        self.min = *values.iter().min().unwrap_or(&0);
    }

    fn max(&mut self, values: &[usize]) {
        self.max = *values.iter().max().unwrap_or(&0);
    }

    fn mean(&mut self, vec: &[usize]) {
        let n = vec.len() as f64;
        self.mean = self.sum as f64 / n;
    }

    fn quartiles(&mut self, values: &[usize]) {
        let sorted = self.sort_vector_asc(values);
        self.q1 = percentile(&sorted, 0.25);
        self.median = percentile(&sorted, 0.5);
        self.q3 = percentile(&sorted, 0.75);
    }

    fn stdev(&mut self, values: &[usize]) {
        let var = self.variance(values);
        self.stdev = var.sqrt();
    }

    fn variance(&self, values: &[usize]) -> f64 {
        // Sample variance is undefined for a single value.
        if values.len() < 2 {
            return 0.0;
        }
        let d_mean = self.dev_mean(values);
        let n = values.len() as f64 - 1.0;
        self.sum_of_square(&d_mean) / n
    }

    #[inline]
    fn sort_vector_asc(&self, values: &[usize]) -> Vec<usize> {
        let mut sorted_vec = values.to_vec();
        sorted_vec.sort_unstable();

        sorted_vec
    }

    #[inline(always)]
    fn sum_of_square(&self, vec: &[f64]) -> f64 {
        let d: f64 = vec.iter().map(|val| val.powf(2.0)).sum();
        d
    }

    #[inline(always)]
    fn dev_mean(&self, vec: &[usize]) -> Vec<f64> {
        vec.iter().map(|&val| val as f64 - self.mean).collect()
    }
}

/// Linear-interpolated percentile of sorted, non-empty `values`.
fn percentile(sorted: &[usize], level: f64) -> f64 {
    let rank = (sorted.len() - 1) as f64 * level;
    let low = sorted[rank.floor() as usize] as f64;
    let high = sorted[rank.ceil() as usize] as f64;
    low + (high - low) * rank.fract()
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamStats {
    pub count: usize,
    pub mean: f64,
    pub min: Option<usize>,
    pub max: Option<usize>,
}

impl Default for StreamStats {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamStats {
    pub fn new() -> Self {
        Self {
            count: 0,
            mean: 0.0,
            min: None,
            max: None,
        }
    }

    pub fn update(&mut self, sum: usize, values: &usize) {
        self.calculate_mean(sum);
        self.calculate_min(values);
        self.calculate_max(values);
    }

    fn calculate_mean(&mut self, sum: usize) {
        self.count += 1;
        self.mean = sum as f64 / self.count as f64;
    }

    fn calculate_min(&mut self, values: &usize) {
        if let Some(min) = self.min {
            if min > *values {
                self.min = Some(*values);
            }
        } else {
            self.min = Some(*values);
        }
    }

    fn calculate_max(&mut self, values: &usize) {
        if let Some(max) = self.max {
            if max < *values {
                self.max = Some(*values);
            }
        } else {
            self.max = Some(*values);
        }
    }
}

/// Contiguity statistics for a vector of contig lengths
/// N50 is the length of the shortest contig at 50% of the total length
/// N75 is the length of the shortest contig at 75% of the total length
/// N90 is the length of the shortest contig at 90% of the total length
/// L50 and L90 are the fewest contigs that reach 50% and 90% of the total length
/// auN is the area under the Nx curve, or the mean of Nx over every x
///
/// # Example
/// ```
/// use segul_core::stats::common::NStats;
///
/// // Contig lengths stored in a vector
/// let contigs = vec![2, 3, 4, 5, 6, 7, 8, 9, 10];
/// let total_len = contigs.iter().sum::<usize>();
/// let mut nstats = NStats::new();
/// nstats.calculate(&contigs, total_len);
///
/// assert_eq!(8, nstats.n50);
/// assert_eq!(5, nstats.n75);
/// assert_eq!(4, nstats.n90);
/// assert_eq!(3, nstats.l50);
/// assert_eq!(7, nstats.l90);
/// ```
pub struct NStats {
    pub n50: usize,
    pub n75: usize,
    pub n90: usize,
    pub l50: usize,
    pub l90: usize,
    pub aun: f64,
}

impl Default for NStats {
    fn default() -> Self {
        Self::new()
    }
}

impl NStats {
    pub fn new() -> Self {
        Self {
            n50: 0,
            n75: 0,
            n90: 0,
            l50: 0,
            l90: 0,
            aun: 0.0,
        }
    }

    /// Calculate the statistics. All stay zero for no contigs.
    pub fn calculate(&mut self, contigs: &[usize], total_len: usize) {
        if contigs.is_empty() || total_len == 0 {
            return;
        }
        let sorted = self.sort_vec_desc(contigs);
        let csum = self.cumsum(&sorted);
        let idx_50 = self.n_idx(50, total_len, &csum);
        let idx_90 = self.n_idx(90, total_len, &csum);
        self.n50 = sorted[idx_50];
        self.n75 = sorted[self.n_idx(75, total_len, &csum)];
        self.n90 = sorted[idx_90];
        self.l50 = idx_50 + 1;
        self.l90 = idx_90 + 1;
        self.aun = sorted.iter().map(|&len| (len as f64).powi(2)).sum::<f64>() / total_len as f64;
    }

    fn sort_vec_desc(&self, vec: &[usize]) -> Vec<usize> {
        let mut sorted_vec = vec.to_vec();
        sorted_vec.sort_by_key(|v| Reverse(*v));

        sorted_vec
    }

    fn cumsum(&self, vec: &[usize]) -> Vec<usize> {
        let mut csum = Vec::new();
        let mut sum = 0;
        vec.iter().for_each(|v| {
            sum += v;
            csum.push(sum);
        });
        csum
    }

    /// Index of the contig that brings the total to `percent` of `total_len`.
    fn n_idx(&self, percent: u128, total_len: usize, csum: &[usize]) -> usize {
        let target = percent * total_len as u128;
        csum.partition_point(|&sum| 100 * (sum as u128) < target)
            .min(csum.len() - 1)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use assert_approx_eq::assert_approx_eq;

    #[test]
    fn median_test() {
        let odd: Vec<usize> = vec![1, 4, 3, 5, 6];
        let even: Vec<usize> = vec![1, 4, 3, 5, 6, 6, 8, 10];
        let mut stat_odd = CommonStats::new();
        stat_odd.calculate(&odd);
        let mut stat_even = CommonStats::new();
        stat_even.calculate(&even);
        assert_eq!(4.0, stat_odd.median);
        assert_eq!(5.5, stat_even.median);
    }
    #[test]
    fn var_test() {
        let data: Vec<usize> = vec![1, 4, 3, 5, 6, 6, 8, 10];
        let exp = 7.982143;
        let mut stat = CommonStats::new();
        stat.calculate(&data);
        let res = stat.variance(&data);
        assert_approx_eq!(exp, res, 6f64);
    }

    #[test]
    fn stdev_test() {
        let data: Vec<usize> = vec![1, 4, 3, 5, 6, 6, 8, 10];
        let exp = 2.825269;
        let mut stat = CommonStats::new();
        stat.calculate(&data);
        assert_approx_eq!(exp, stat.stdev, 6f64);
    }

    #[test]
    fn csum_test() {
        let a = vec![1, 2, 3];
        let res = vec![1, 3, 6];
        let nstat = NStats::new();
        assert_eq!(res, nstat.cumsum(&a));
    }

    #[test]
    fn sorted_vec_desc_test() {
        let a = vec![1, 2, 3];
        let res = vec![3, 2, 1];
        let nstat = NStats::new();
        assert_eq!(res, nstat.sort_vec_desc(&a));
    }

    #[test]
    fn n50_stats_test() {
        let contigs = vec![2, 3, 4, 5, 6, 7, 8, 9, 10];
        let sum = contigs.iter().sum::<usize>();
        let mut seq = NStats::new();
        seq.calculate(&contigs, sum);
        assert_eq!(8, seq.n50);
        assert_eq!(5, seq.n75);
        assert_eq!(4, seq.n90);
        assert_eq!((3, 7), (seq.l50, seq.l90));
        assert_approx_eq!(384.0 / 54.0, seq.aun, 1e-9);
    }

    #[test]
    fn nstats_do_not_round_down_test() {
        // The longest contig holds 88.9% of the total, so N90 needs both.
        let mut seq = NStats::new();
        seq.calculate(&[8, 1], 9);
        assert_eq!((8, 1), (seq.n50, seq.n90));
        assert_eq!((1, 2), (seq.l50, seq.l90));
    }

    #[test]
    fn quartile_test() {
        let mut stat = CommonStats::new();
        stat.calculate(&[4, 1, 3, 2]);
        assert_eq!((1.75, 2.5, 3.25), (stat.q1, stat.median, stat.q3));
        stat.calculate(&[42]);
        assert_eq!((42.0, 42.0), (stat.q1, stat.q3));
    }

    #[test]
    fn test_empty_and_single_values() {
        let mut stats = CommonStats::new();
        stats.calculate(&[]);
        assert_eq!((stats.mean, stats.median, stats.stdev), (0.0, 0.0, 0.0));
        stats.calculate(&[42]);
        assert_eq!((stats.mean, stats.stdev), (42.0, 0.0));
        let mut nstats = NStats::new();
        nstats.calculate(&[], 0);
        assert_eq!(nstats.n50, 0);
    }
}
