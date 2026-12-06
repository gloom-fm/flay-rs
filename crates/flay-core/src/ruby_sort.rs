//! The order Ruby's `Enumerable#sort_by` gives. `sort_by` is not stable, so
//! elements with equal keys come out in the order Ruby's algorithm leaves
//! them:
//!
//! - When every key is a Float or an Integer, `sort_by` uses its own
//!   introsort (`rb_uniform_intro_sort_2` in `enum.c`), the same in 3.3, 3.4
//!   and 4.0. [`sort_by_numeric_keys`] ports it.
//! - Otherwise it calls `ruby_qsort`, which is the C library's `qsort_r` when
//!   that is GNU's (`HAVE_GNU_QSORT_R`). [`ruby_qsort`] calls the same
//!   function.

use std::cmp::Ordering;

/// One `sort_by` entry: the key and the element's index.
type Entry = (f64, usize);

/// The indexes of `keys` in the order `sort_by` yields the elements, for
/// keys that are all Floats or Integers (given here as `f64`).
pub fn sort_by_numeric_keys(keys: &[f64]) -> Vec<usize> {
    let mut entries: Vec<Entry> = keys.iter().copied().zip(0..).collect();
    // `if (RARRAY_LEN(ary) > 2)`: the buffer holds two VALUEs per element.
    if entries.len() > 1 {
        uniform_intro_sort(&mut entries);
    }
    entries.into_iter().map(|(_, index)| index).collect()
}

/// `rb_uniform_is_less`.
fn uniform_is_less(a: f64, b: f64) -> bool {
    a < b
}

/// `rb_uniform_intro_sort_2`: returns at once when the keys are already in
/// order, then sorts with a depth limit of twice `floor(log2(n))`.
fn uniform_intro_sort(entries: &mut [Entry]) {
    let n = entries.len();
    let depth = (usize::BITS - 1 - n.leading_zeros()) as usize;
    let sorted = entries.windows(2).all(|pair| !uniform_is_larger(pair[0].0, pair[1].0));
    if sorted {
        return;
    }
    uniform_quicksort_intro(entries, 0, n, depth << 1);
}

/// `rb_uniform_is_larger`.
fn uniform_is_larger(a: f64, b: f64) -> bool {
    a > b
}

/// `rb_uniform_quicksort_intro_2` on `entries[begin..end]`. The two ranges
/// it recurses into can share one element (equal to the pivot), so this
/// works on index bounds as the C code does on pointers.
fn uniform_quicksort_intro(entries: &mut [Entry], begin: usize, end: usize, depth: usize) {
    if end - begin <= 16 {
        uniform_insertion_sort(&mut entries[begin..end]);
        return;
    }
    if depth == 0 {
        uniform_heapsort(&mut entries[begin..end]);
        return;
    }

    let pivot = median_of_three(entries[begin].0, entries[begin + ((end - begin) >> 1)].0, entries[end - 1].0);
    let mut i = begin as isize;
    let mut j = end as isize - 1;
    loop {
        while uniform_is_less(entries[i as usize].0, pivot) {
            i += 1;
        }
        while uniform_is_less(pivot, entries[j as usize].0) {
            j -= 1;
        }
        if i <= j {
            entries.swap(i as usize, j as usize);
            i += 1;
            j -= 1;
        }
        if i > j {
            break;
        }
    }
    let j = (j + 1) as usize;
    let i = i as usize;
    if end - j > 1 {
        uniform_quicksort_intro(entries, j, end, depth - 1);
    }
    if i - begin > 1 {
        uniform_quicksort_intro(entries, begin, i, depth - 1);
    }
}

/// `med3_val`.
fn median_of_three(a: f64, b: f64, c: f64) -> f64 {
    let less = uniform_is_less;
    if less(a, b) {
        if less(b, c) {
            b
        } else if less(c, a) {
            a
        } else {
            c
        }
    } else if less(c, b) {
        b
    } else if less(a, c) {
        a
    } else {
        c
    }
}

/// `rb_uniform_insertionsort_2`: an element smaller than the first goes to
/// the front; any other moves left past every larger element.
fn uniform_insertion_sort(entries: &mut [Entry]) {
    for index in 1..entries.len() {
        let entry = entries[index];
        let mut j = index;
        if uniform_is_less(entry.0, entries[0].0) {
            entries.copy_within(0..index, 1);
            j = 0;
        } else {
            while uniform_is_less(entry.0, entries[j - 1].0) {
                entries[j] = entries[j - 1];
                j -= 1;
            }
        }
        entries[j] = entry;
    }
}

/// `rb_uniform_heapsort_2`.
fn uniform_heapsort(entries: &mut [Entry]) {
    let n = entries.len();
    if n < 2 {
        return;
    }
    for offset in (0..n >> 1).rev() {
        uniform_heap_down(entries, offset, n - 1);
    }
    for last in (1..n).rev() {
        entries.swap(0, last);
        uniform_heap_down(entries, 0, last - 1);
    }
}

/// `rb_uniform_heap_down_2`: `last` is the index of the heap's last entry.
fn uniform_heap_down(entries: &mut [Entry], mut offset: usize, last: usize) {
    let entry = entries[offset];
    loop {
        let mut child = (offset << 1) + 1;
        if child > last {
            break;
        }
        if child < last && uniform_is_less(entries[child].0, entries[child + 1].0) {
            child += 1;
        }
        if !uniform_is_less(entry.0, entries[child].0) {
            break;
        }
        entries[offset] = entries[child];
        offset = child;
    }
    entries[offset] = entry;
}

/// `ruby_qsort`, which Ruby defines as the C library's `qsort_r` on glibc.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn ruby_qsort<T, F: FnMut(&T, &T) -> Ordering>(elements: &mut [T], mut compare: F) {
    use std::ffi::{c_int, c_void};

    extern "C" {
        fn qsort_r(
            base: *mut c_void,
            count: usize,
            size: usize,
            compare: unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void) -> c_int,
            argument: *mut c_void,
        );
    }

    unsafe extern "C" fn trampoline<T, F: FnMut(&T, &T) -> Ordering>(
        a: *const c_void,
        b: *const c_void,
        argument: *mut c_void,
    ) -> c_int {
        // SAFETY: qsort_r passes pointers to elements of the slice and the
        // closure given below.
        let (compare, a, b) = unsafe { (&mut *(argument as *mut F), &*(a as *const T), &*(b as *const T)) };
        compare(a, b) as c_int
    }

    // SAFETY: the pointer and length describe the slice; qsort_r only
    // moves whole elements, which are plain data here.
    unsafe {
        qsort_r(
            elements.as_mut_ptr() as *mut c_void,
            elements.len(),
            std::mem::size_of::<T>(),
            trampoline::<T, F>,
            &mut compare as *mut F as *mut c_void,
        );
    }
}

/// `ruby_qsort` on platforms without glibc: a stable sort, which gives
/// glibc's order (its `qsort_r` is a merge sort) but may not give the
/// platform's.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn ruby_qsort<T>(elements: &mut [T], compare: impl FnMut(&T, &T) -> Ordering) {
    elements.sort_by(compare);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(1..40).map { |i| -(i % 3).to_f }`, sorted with `sort_by` on Ruby
    /// 3.3.14 (x86_64 Linux): the 1-based positions.
    const KEYS_40: fn() -> Vec<f64> = || (1..=40).map(|i| -f64::from(i % 3)).collect();

    fn one_based(order: Vec<usize>) -> Vec<usize> {
        order.into_iter().map(|index| index + 1).collect()
    }

    #[test]
    fn ruby_3_3_order_for_ties() {
        let expected = [
            20, 23, 17, 26, 14, 29, 11, 32, 8, 35, 5, 38, 2, 31, 34, 28, 37, 25, 22, 40, 1, 4, 7, 10, 13, 16, 19, 15,
            27, 12, 30, 24, 9, 33, 18, 6, 36, 3, 39, 21,
        ];
        assert_eq!(one_based(sort_by_numeric_keys(&KEYS_40())), expected);
    }

    #[test]
    fn sorted_keys_keep_their_order() {
        assert_eq!(sort_by_numeric_keys(&[1.0, 1.0, 2.0]), vec![0, 1, 2]);
        assert_eq!(sort_by_numeric_keys(&[]), Vec::<usize>::new());
    }

    #[test]
    fn deep_inputs_use_heapsort_and_stay_sorted() {
        let keys: Vec<f64> = (0..5000).map(|i| f64::from((i * 7919) % 101)).collect();
        let order = sort_by_numeric_keys(&keys);
        assert!(order.windows(2).all(|pair| keys[pair[0]] <= keys[pair[1]]));
    }
}
