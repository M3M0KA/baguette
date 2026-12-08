//! Lane 2 (`stdlib-collections`) runtime module: `BagSet`, `BagDeque`, `BagHeap`, `BagBTreeMap`,
//! `std.iter`, expanded `std.math`, `std.parse`, and `str` UFCS helpers.

use std::collections::{binary_heap, btree_map, hash_set, vec_deque, BTreeMap, BinaryHeap, HashSet, VecDeque};
use std::hash::Hash;

use crate::errors::ParseError;
use crate::prelude::BagLen;

// ============================================================================
// Lookup Marker Types & Trait (handles `T`, `&T`, and `&str` cleanly)
// ============================================================================

#[doc(hidden)]
pub struct ByVal;

#[doc(hidden)]
pub struct ByRef;

#[doc(hidden)]
pub struct ByStr;

#[doc(hidden)]
pub struct ByStrRef;

/// Polymorphic lookup adapter enabling container query methods (`contains`, `remove`, `get`,
/// `contains_key`) to accept both owned `Copy` values (`i32`), borrowed `&T` references, and
/// `&str` slices for `String`-keyed collections without heap allocation.
pub trait BagLookup<Target, M> {
    fn in_set(&self, set: &HashSet<Target>) -> bool
    where
        Target: Eq + Hash;

    fn remove_from_set(&self, set: &mut HashSet<Target>) -> bool
    where
        Target: Eq + Hash;

    fn map_get<'a, V>(&self, map: &'a BTreeMap<Target, V>) -> Option<&'a V>
    where
        Target: Ord;

    fn map_remove<V>(&self, map: &mut BTreeMap<Target, V>) -> Option<V>
    where
        Target: Ord;

    fn map_contains_key<V>(&self, map: &BTreeMap<Target, V>) -> bool
    where
        Target: Ord;

    fn in_deque(&self, dq: &VecDeque<Target>) -> bool
    where
        Target: PartialEq;

    fn in_heap(&self, heap: &BinaryHeap<Target>) -> bool
    where
        Target: PartialEq;
}

impl<T> BagLookup<T, ByVal> for T {
    #[inline]
    fn in_set(&self, set: &HashSet<T>) -> bool
    where
        T: Eq + Hash,
    {
        set.contains(self)
    }

    #[inline]
    fn remove_from_set(&self, set: &mut HashSet<T>) -> bool
    where
        T: Eq + Hash,
    {
        set.remove(self)
    }

    #[inline]
    fn map_get<'a, V>(&self, map: &'a BTreeMap<T, V>) -> Option<&'a V>
    where
        T: Ord,
    {
        map.get(self)
    }

    #[inline]
    fn map_remove<V>(&self, map: &mut BTreeMap<T, V>) -> Option<V>
    where
        T: Ord,
    {
        map.remove(self)
    }

    #[inline]
    fn map_contains_key<V>(&self, map: &BTreeMap<T, V>) -> bool
    where
        T: Ord,
    {
        map.contains_key(self)
    }

    #[inline]
    fn in_deque(&self, dq: &VecDeque<T>) -> bool
    where
        T: PartialEq,
    {
        dq.contains(self)
    }

    #[inline]
    fn in_heap(&self, heap: &BinaryHeap<T>) -> bool
    where
        T: PartialEq,
    {
        heap.iter().any(|x| x == self)
    }
}

impl<T> BagLookup<T, ByRef> for &T {
    #[inline]
    fn in_set(&self, set: &HashSet<T>) -> bool
    where
        T: Eq + Hash,
    {
        set.contains(*self)
    }

    #[inline]
    fn remove_from_set(&self, set: &mut HashSet<T>) -> bool
    where
        T: Eq + Hash,
    {
        set.remove(*self)
    }

    #[inline]
    fn map_get<'a, V>(&self, map: &'a BTreeMap<T, V>) -> Option<&'a V>
    where
        T: Ord,
    {
        map.get(*self)
    }

    #[inline]
    fn map_remove<V>(&self, map: &mut BTreeMap<T, V>) -> Option<V>
    where
        T: Ord,
    {
        map.remove(*self)
    }

    #[inline]
    fn map_contains_key<V>(&self, map: &BTreeMap<T, V>) -> bool
    where
        T: Ord,
    {
        map.contains_key(*self)
    }

    #[inline]
    fn in_deque(&self, dq: &VecDeque<T>) -> bool
    where
        T: PartialEq,
    {
        dq.contains(*self)
    }

    #[inline]
    fn in_heap(&self, heap: &BinaryHeap<T>) -> bool
    where
        T: PartialEq,
    {
        heap.iter().any(|x| x == *self)
    }
}

impl BagLookup<String, ByStr> for &str {
    #[inline]
    fn in_set(&self, set: &HashSet<String>) -> bool {
        set.contains(*self)
    }

    #[inline]
    fn remove_from_set(&self, set: &mut HashSet<String>) -> bool {
        set.remove(*self)
    }

    #[inline]
    fn map_get<'a, V>(&self, map: &'a BTreeMap<String, V>) -> Option<&'a V> {
        map.get(*self)
    }

    #[inline]
    fn map_remove<V>(&self, map: &mut BTreeMap<String, V>) -> Option<V> {
        map.remove(*self)
    }

    #[inline]
    fn map_contains_key<V>(&self, map: &BTreeMap<String, V>) -> bool {
        map.contains_key(*self)
    }

    #[inline]
    fn in_deque(&self, dq: &VecDeque<String>) -> bool {
        dq.iter().any(|x| x == *self)
    }

    #[inline]
    fn in_heap(&self, heap: &BinaryHeap<String>) -> bool {
        heap.iter().any(|x| x == *self)
    }
}

impl BagLookup<String, ByStrRef> for &&str {
    #[inline]
    fn in_set(&self, set: &HashSet<String>) -> bool {
        set.contains(**self)
    }

    #[inline]
    fn remove_from_set(&self, set: &mut HashSet<String>) -> bool {
        set.remove(**self)
    }

    #[inline]
    fn map_get<'a, V>(&self, map: &'a BTreeMap<String, V>) -> Option<&'a V> {
        map.get(**self)
    }

    #[inline]
    fn map_remove<V>(&self, map: &mut BTreeMap<String, V>) -> Option<V> {
        map.remove(**self)
    }

    #[inline]
    fn map_contains_key<V>(&self, map: &BTreeMap<String, V>) -> bool {
        map.contains_key(**self)
    }

    #[inline]
    fn in_deque(&self, dq: &VecDeque<String>) -> bool {
        dq.iter().any(|x| x == **self)
    }

    #[inline]
    fn in_heap(&self, heap: &BinaryHeap<String>) -> bool {
        heap.iter().any(|x| x == **self)
    }
}

// ============================================================================
// Set[T] -> BagSet<T>
// ============================================================================

/// Hash-based unordered set exposed to Baguette as `std.collections.Set[T]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagSet<T: Eq + Hash>(HashSet<T>);

impl<T: Eq + Hash> Default for BagSet<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Eq + Hash> BagSet<T> {
    /// Creates an empty `BagSet`.
    #[inline]
    pub fn new() -> Self {
        Self(HashSet::new())
    }

    /// Inserts `value`, returning `true` if it was not already present.
    #[inline]
    pub fn insert(&mut self, value: T) -> bool {
        self.0.insert(value)
    }

    /// Removes `value`, returning `true` if it was present.
    #[inline]
    pub fn remove<M>(&mut self, value: impl BagLookup<T, M>) -> bool {
        value.remove_from_set(&mut self.0)
    }

    /// Returns `true` if `value` is present in the set.
    #[inline]
    pub fn contains<M>(&self, value: impl BagLookup<T, M>) -> bool {
        value.in_set(&self.0)
    }

    /// Returns the number of elements in the set.
    #[inline]
    pub fn len(&self) -> i32 {
        self.0.len() as i32
    }

    /// Returns `true` if the set contains no elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Removes all elements from the set.
    #[inline]
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Returns a new set containing all elements from `self` and `other`.
    #[inline]
    pub fn union(&self, other: &Self) -> Self
    where
        T: Clone,
    {
        Self(self.0.union(&other.0).cloned().collect())
    }

    /// Returns a new set containing elements present in both `self` and `other`.
    #[inline]
    pub fn intersection(&self, other: &Self) -> Self
    where
        T: Clone,
    {
        Self(self.0.intersection(&other.0).cloned().collect())
    }

    /// Collects all elements into a `Vec<T>`.
    #[inline]
    pub fn to_list(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.0.iter().cloned().collect()
    }

    /// Returns a borrowing iterator over the set elements.
    #[inline]
    pub fn iter(&self) -> hash_set::Iter<'_, T> {
        self.0.iter()
    }
}

impl<T: Eq + Hash> BagLen for BagSet<T> {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl<T: Eq + Hash> IntoIterator for BagSet<T> {
    type Item = T;
    type IntoIter = hash_set::IntoIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, T: Eq + Hash> IntoIterator for &'a BagSet<T> {
    type Item = &'a T;
    type IntoIter = hash_set::Iter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// ============================================================================
// Deque[T] -> BagDeque<T>
// ============================================================================

/// Double-ended queue exposed to Baguette as `std.collections.Deque[T]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagDeque<T>(VecDeque<T>);

impl<T> Default for BagDeque<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T> BagDeque<T> {
    /// Creates an empty `BagDeque`.
    #[inline]
    pub fn new() -> Self {
        Self(VecDeque::new())
    }

    /// Prepends `value` to the front of the deque.
    #[inline]
    pub fn push_front(&mut self, value: T) {
        self.0.push_front(value);
    }

    /// Appends `value` to the back of the deque.
    #[inline]
    pub fn push_back(&mut self, value: T) {
        self.0.push_back(value);
    }

    /// Removes and returns the front element, or `None` if empty.
    #[inline]
    pub fn pop_front(&mut self) -> Option<T> {
        self.0.pop_front()
    }

    /// Removes and returns the back element, or `None` if empty.
    #[inline]
    pub fn pop_back(&mut self) -> Option<T> {
        self.0.pop_back()
    }

    /// Returns a clone of the front element, or `None` if empty.
    #[inline]
    pub fn front(&self) -> Option<T>
    where
        T: Clone,
    {
        self.0.front().cloned()
    }

    /// Returns a clone of the back element, or `None` if empty.
    #[inline]
    pub fn back(&self) -> Option<T>
    where
        T: Clone,
    {
        self.0.back().cloned()
    }

    /// Returns the number of elements in the deque.
    #[inline]
    pub fn len(&self) -> i32 {
        self.0.len() as i32
    }

    /// Returns `true` if the deque contains no elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns `true` if `value` is present in the deque.
    #[inline]
    pub fn contains<M>(&self, value: impl BagLookup<T, M>) -> bool
    where
        T: PartialEq,
    {
        value.in_deque(&self.0)
    }

    /// Returns a borrowing iterator over the deque elements from front to back.
    #[inline]
    pub fn iter(&self) -> vec_deque::Iter<'_, T> {
        self.0.iter()
    }
}

impl<T> BagLen for BagDeque<T> {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl<T> IntoIterator for BagDeque<T> {
    type Item = T;
    type IntoIter = vec_deque::IntoIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a BagDeque<T> {
    type Item = &'a T;
    type IntoIter = vec_deque::Iter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// ============================================================================
// Heap[T] -> BagHeap<T>
// ============================================================================

/// Max-heap priority queue exposed to Baguette as `std.collections.Heap[T]`.
#[derive(Clone, Debug)]
pub struct BagHeap<T>(BinaryHeap<T>);

impl<T: Ord> Default for BagHeap<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Ord> BagHeap<T> {
    /// Creates an empty max-heap.
    #[inline]
    pub fn new() -> Self {
        Self(BinaryHeap::new())
    }

    /// Pushes `value` onto the heap.
    #[inline]
    pub fn push(&mut self, value: T) {
        self.0.push(value);
    }

    /// Removes and returns the greatest element, or `None` if empty.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        self.0.pop()
    }

    /// Returns a clone of the greatest element without removing it, or `None` if empty.
    #[inline]
    pub fn peek(&self) -> Option<T>
    where
        T: Clone,
    {
        self.0.peek().cloned()
    }

    /// Returns `true` if `value` is contained in the heap.
    #[inline]
    pub fn contains<M>(&self, value: impl BagLookup<T, M>) -> bool {
        value.in_heap(&self.0)
    }
}

impl<T> BagHeap<T> {
    /// Returns the number of elements in the heap.
    #[inline]
    pub fn len(&self) -> i32 {
        self.0.len() as i32
    }

    /// Returns `true` if the heap contains no elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns a borrowing iterator over the heap elements in arbitrary order.
    #[inline]
    pub fn iter(&self) -> binary_heap::Iter<'_, T> {
        self.0.iter()
    }
}

impl<T> BagLen for BagHeap<T> {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl<T> IntoIterator for BagHeap<T> {
    type Item = T;
    type IntoIter = binary_heap::IntoIter<T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a BagHeap<T> {
    type Item = &'a T;
    type IntoIter = binary_heap::Iter<'a, T>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// ============================================================================
// BTreeMap[K, V] -> BagBTreeMap<K, V>
// ============================================================================

/// Ordered key-value map exposed to Baguette as `std.collections.BTreeMap[K, V]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BagBTreeMap<K, V>(BTreeMap<K, V>);

impl<K, V> Default for BagBTreeMap<K, V> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> BagBTreeMap<K, V> {
    /// Creates an empty `BagBTreeMap`.
    #[inline]
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Inserts `key` and `value`, returning the previous value if the key existed.
    #[inline]
    pub fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        K: Ord,
    {
        self.0.insert(key, value)
    }

    /// Returns a clone of the value associated with `key`, if present.
    #[inline]
    pub fn get<M>(&self, key: impl BagLookup<K, M>) -> Option<V>
    where
        K: Ord,
        V: Clone,
    {
        key.map_get(&self.0).cloned()
    }

    /// Removes `key` from the map and returns its value if present.
    #[inline]
    pub fn remove<M>(&mut self, key: impl BagLookup<K, M>) -> Option<V>
    where
        K: Ord,
    {
        key.map_remove(&mut self.0)
    }

    /// Returns `true` if `key` is present in the map.
    #[inline]
    pub fn contains_key<M>(&self, key: impl BagLookup<K, M>) -> bool
    where
        K: Ord,
    {
        key.map_contains_key(&self.0)
    }

    /// Alias for [`Self::contains_key`] supporting `k in map` lowering.
    #[inline]
    pub fn contains<M>(&self, key: impl BagLookup<K, M>) -> bool
    where
        K: Ord,
    {
        self.contains_key(key)
    }

    /// Returns all keys in sorted order.
    #[inline]
    pub fn keys(&self) -> Vec<K>
    where
        K: Clone,
    {
        self.0.keys().cloned().collect()
    }

    /// Returns all values ordered by their keys.
    #[inline]
    pub fn values(&self) -> Vec<V>
    where
        V: Clone,
    {
        self.0.values().cloned().collect()
    }

    /// Returns the number of entries in the map.
    #[inline]
    pub fn len(&self) -> i32 {
        self.0.len() as i32
    }

    /// Returns `true` if the map contains no entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns a borrowing iterator over sorted `(key, value)` pairs.
    #[inline]
    pub fn iter(&self) -> btree_map::Iter<'_, K, V> {
        self.0.iter()
    }
}

impl<K, V> BagLen for BagBTreeMap<K, V> {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl<K, V> IntoIterator for BagBTreeMap<K, V> {
    type Item = (K, V);
    type IntoIter = btree_map::IntoIter<K, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a, K, V> IntoIterator for &'a BagBTreeMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = btree_map::Iter<'a, K, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

// ============================================================================
// std.iter helpers
// ============================================================================

/// Pairs each element of `xs` with its 0-based `i32` index.
#[inline]
pub fn iter_enumerate<T: Clone>(xs: &[T]) -> Vec<(i32, T)> {
    xs.iter()
        .enumerate()
        .map(|(i, x)| (i as i32, x.clone()))
        .collect()
}

/// Zips two slices up to the shorter slice's length.
#[inline]
pub fn iter_zip<A: Clone, B: Clone>(a: &[A], b: &[B]) -> Vec<(A, B)> {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x.clone(), y.clone()))
        .collect()
}

/// Returns a new sorted `Vec<T>` without mutating `xs`.
#[inline]
pub fn iter_sorted<T: Ord + Clone>(xs: &[T]) -> Vec<T> {
    let mut out = xs.to_vec();
    out.sort();
    out
}

/// Returns a new `Vec<T>` with elements in reverse order.
#[inline]
pub fn iter_reversed<T: Clone>(xs: &[T]) -> Vec<T> {
    xs.iter().rev().cloned().collect()
}

/// Sums all `i32` elements in `xs`.
#[inline]
pub fn iter_sum_int(xs: &[i32]) -> i32 {
    xs.iter().copied().sum()
}

/// Sums all `f64` elements in `xs`.
#[inline]
pub fn iter_sum_f64(xs: &[f64]) -> f64 {
    xs.iter().copied().sum()
}

/// Transforms each element of `xs` using `f`.
#[inline]
pub fn iter_map<T: Clone, U>(xs: &[T], mut f: impl FnMut(T) -> U) -> Vec<U> {
    xs.iter().map(|x| f(x.clone())).collect()
}

/// Keeps only elements of `xs` for which `pred` returns `true`.
#[inline]
pub fn iter_filter<T: Clone>(xs: &[T], mut pred: impl FnMut(T) -> bool) -> Vec<T> {
    xs.iter().filter(|x| pred((*x).clone())).cloned().collect()
}

/// Returns `true` if `pred` returns `true` for at least one element of `xs`.
#[inline]
pub fn iter_any<T: Clone>(xs: &[T], mut pred: impl FnMut(T) -> bool) -> bool {
    xs.iter().any(|x| pred(x.clone()))
}

/// Returns `true` if `pred` returns `true` for every element of `xs` (vacuously `true` on empty).
#[inline]
pub fn iter_all<T: Clone>(xs: &[T], mut pred: impl FnMut(T) -> bool) -> bool {
    xs.iter().all(|x| pred(x.clone()))
}

/// Splits `xs` into contiguous chunks of at most `size` elements (returns empty if `size <= 0`).
#[inline]
pub fn iter_chunks<T: Clone>(xs: &[T], size: i32) -> Vec<Vec<T>> {
    if size <= 0 {
        return Vec::new();
    }
    xs.chunks(size as usize).map(|c| c.to_vec()).collect()
}

/// Folds `xs` left-to-right starting from `init` with accumulator function `f`.
#[inline]
pub fn iter_fold<T: Clone, Acc>(
    xs: &[T],
    mut init: Acc,
    mut f: impl FnMut(Acc, T) -> Acc,
) -> Acc {
    for x in xs {
        init = f(init, x.clone());
    }
    init
}

// ============================================================================
// Expanded std.math helpers & constants
// ============================================================================

/// Circle constant tau (`2 * PI`).
pub const MATH_TAU: f64 = std::f64::consts::TAU;

#[inline]
pub fn math_sin(x: f64) -> f64 {
    x.sin()
}

#[inline]
pub fn math_cos(x: f64) -> f64 {
    x.cos()
}

#[inline]
pub fn math_tan(x: f64) -> f64 {
    x.tan()
}

#[inline]
pub fn math_asin(x: f64) -> f64 {
    x.asin()
}

#[inline]
pub fn math_acos(x: f64) -> f64 {
    x.acos()
}

#[inline]
pub fn math_atan(x: f64) -> f64 {
    x.atan()
}

#[inline]
pub fn math_atan2(y: f64, x: f64) -> f64 {
    y.atan2(x)
}

#[inline]
pub fn math_ln(x: f64) -> f64 {
    x.ln()
}

#[inline]
pub fn math_log10(x: f64) -> f64 {
    x.log10()
}

#[inline]
pub fn math_log2(x: f64) -> f64 {
    x.log2()
}

#[inline]
pub fn math_exp(x: f64) -> f64 {
    x.exp()
}

#[inline]
pub fn math_floor(x: f64) -> f64 {
    x.floor()
}

#[inline]
pub fn math_ceil(x: f64) -> f64 {
    x.ceil()
}

#[inline]
pub fn math_round(x: f64) -> f64 {
    x.round()
}

#[inline]
pub fn math_pow_f64(base: f64, exp: f64) -> f64 {
    base.powf(exp)
}

#[inline]
pub fn math_abs_f64(x: f64) -> f64 {
    x.abs()
}

#[inline]
pub fn math_clamp_int(x: i32, lo: i32, hi: i32) -> i32 {
    x.clamp(lo, hi)
}

#[inline]
pub fn math_clamp_f64(x: f64, lo: f64, hi: f64) -> f64 {
    x.clamp(lo, hi)
}

// ============================================================================
// std.parse helpers
// ============================================================================

/// Parses a trimmed string slice into `i32`, returning [`ParseError`] on failure.
#[inline]
pub fn parse_int(s: &str) -> Result<i32, ParseError> {
    s.trim()
        .parse::<i32>()
        .map_err(|e| ParseError::new(format!("invalid int `{s}`: {e}")))
}

/// Parses a trimmed string slice into `i64`, returning [`ParseError`] on failure.
#[inline]
pub fn parse_i64(s: &str) -> Result<i64, ParseError> {
    s.trim()
        .parse::<i64>()
        .map_err(|e| ParseError::new(format!("invalid i64 `{s}`: {e}")))
}

/// Parses a trimmed string slice into `f64`, returning [`ParseError`] on failure.
#[inline]
pub fn parse_f64(s: &str) -> Result<f64, ParseError> {
    s.trim()
        .parse::<f64>()
        .map_err(|e| ParseError::new(format!("invalid f64 `{s}`: {e}")))
}

/// Parses a trimmed string slice (`"true"` or `"false"`) into `bool`.
#[inline]
pub fn parse_bool(s: &str) -> Result<bool, ParseError> {
    match s.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(ParseError::new(format!("invalid bool `{s}`"))),
    }
}

// ============================================================================
// str UFCS helpers
// ============================================================================

/// Replaces all non-overlapping occurrences of `from` with `to` in `s`.
#[inline]
pub fn str_replace(s: &str, from: &str, to: &str) -> String {
    s.replace(from, to)
}

/// Returns `true` if `s` starts with `pat`.
#[inline]
pub fn str_starts_with(s: &str, pat: &str) -> bool {
    s.starts_with(pat)
}

/// Returns `true` if `s` ends with `pat`.
#[inline]
pub fn str_ends_with(s: &str, pat: &str) -> bool {
    s.ends_with(pat)
}

/// Returns `true` if `s` contains `pat`.
#[inline]
pub fn str_contains(s: &str, pat: &str) -> bool {
    s.contains(pat)
}

/// Returns the lowercase equivalent of `s` as an owned `String`.
#[inline]
pub fn str_to_lower(s: &str) -> String {
    s.to_lowercase()
}

/// Returns the uppercase equivalent of `s` as an owned `String`.
#[inline]
pub fn str_to_upper(s: &str) -> String {
    s.to_uppercase()
}

/// Splits `s` into lines (`\n` / `\r\n`), returning owned `String` elements.
#[inline]
pub fn str_lines(s: &str) -> Vec<String> {
    s.lines().map(ToOwned::to_owned).collect()
}

/// Splits `s` by `sep`, returning owned `String` elements.
#[inline]
pub fn str_split(s: &str, sep: &str) -> Vec<String> {
    s.split(sep).map(ToOwned::to_owned).collect()
}

/// Trims leading and trailing whitespace from `s`, returning an owned `String`.
#[inline]
pub fn str_trim(s: &str) -> String {
    s.trim().to_owned()
}

/// Repeats `s` `n` times (returns empty string if `n <= 0`).
#[inline]
pub fn str_repeat(s: &str, n: i32) -> String {
    if n <= 0 {
        String::new()
    } else {
        s.repeat(n as usize)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::bag_len;

    #[test]
    fn bag_set_operations_and_iteration() {
        let mut a = BagSet::new();
        assert!(a.is_empty());
        assert!(a.insert("alpha".to_owned()));
        assert!(!a.insert("alpha".to_owned()));
        assert!(a.insert("beta".to_owned()));
        assert_eq!(a.len(), 2);
        assert_eq!(bag_len(&a), 2);
        assert!(a.contains("alpha"));
        let owned_beta = "beta".to_owned();
        assert!(a.contains(&owned_beta));

        let mut b = BagSet::new();
        b.insert("beta".to_owned());
        b.insert("gamma".to_owned());

        let u = a.union(&b);
        assert_eq!(u.len(), 3);
        assert!(u.contains("alpha"));
        assert!(u.contains("gamma"));

        let inter = a.intersection(&b);
        assert_eq!(inter.len(), 1);
        assert!(inter.contains("beta"));

        let mut refs = 0;
        for item in &a {
            assert!(!item.is_empty());
            refs += 1;
        }
        assert_eq!(refs, 2);

        let list = a.to_list();
        assert_eq!(list.len(), 2);
        assert!(a.remove("alpha"));
        assert!(!a.remove("alpha"));
        a.clear();
        assert!(a.is_empty());

        let mut ints = BagSet::new();
        ints.insert(10);
        ints.insert(20);
        assert!(ints.contains(10));
        assert!(ints.contains(&20));
        assert!(!ints.contains(30));
        let sum_owned: i32 = ints.into_iter().sum();
        assert_eq!(sum_owned, 30);
    }

    #[test]
    fn bag_deque_operations_and_iteration() {
        let mut dq = BagDeque::new();
        assert!(dq.is_empty());
        dq.push_back(2);
        dq.push_front(1);
        dq.push_back(3);
        assert_eq!(dq.len(), 3);
        assert_eq!(dq.front(), Some(1));
        assert_eq!(dq.back(), Some(3));
        assert!(dq.contains(2));
        assert!(!dq.contains(99));

        let collected: Vec<i32> = (&dq).into_iter().copied().collect();
        assert_eq!(collected, vec![1, 2, 3]);

        assert_eq!(dq.pop_front(), Some(1));
        assert_eq!(dq.pop_back(), Some(3));
        assert_eq!(dq.pop_front(), Some(2));
        assert_eq!(dq.pop_front(), None);
        assert_eq!(dq.pop_back(), None);
        assert!(dq.is_empty());

        let mut sdq = BagDeque::new();
        sdq.push_back("hello".to_owned());
        assert!(sdq.contains("hello"));
        let owned: Vec<String> = sdq.into_iter().collect();
        assert_eq!(owned, vec!["hello".to_owned()]);
    }

    #[test]
    fn bag_heap_max_order_and_iteration() {
        let mut heap = BagHeap::new();
        assert!(heap.is_empty());
        heap.push(5);
        heap.push(20);
        heap.push(10);
        assert_eq!(heap.len(), 3);
        assert_eq!(heap.peek(), Some(20));
        assert!(heap.contains(10));
        assert!(!heap.contains(99));

        let ref_sum: i32 = (&heap).into_iter().copied().sum();
        assert_eq!(ref_sum, 35);

        assert_eq!(heap.pop(), Some(20));
        assert_eq!(heap.pop(), Some(10));
        assert_eq!(heap.pop(), Some(5));
        assert_eq!(heap.pop(), None);
        assert!(heap.is_empty());
    }

    #[test]
    fn bag_btreemap_ordered_operations_and_iteration() {
        let mut map = BagBTreeMap::new();
        assert!(map.is_empty());
        assert_eq!(map.insert("b".to_owned(), 2), None);
        assert_eq!(map.insert("a".to_owned(), 1), None);
        assert_eq!(map.insert("c".to_owned(), 3), None);
        assert_eq!(map.insert("b".to_owned(), 20), Some(2));
        assert_eq!(map.len(), 3);

        assert_eq!(map.get("a"), Some(1));
        assert_eq!(map.get("z"), None);
        assert!(map.contains_key("b"));
        assert!(map.contains("c"));
        assert!(!map.contains_key("z"));

        assert_eq!(map.keys(), vec!["a", "b", "c"]);
        assert_eq!(map.values(), vec![1, 20, 3]);

        let pairs: Vec<(String, i32)> = (&map).into_iter().map(|(k, v)| (k.clone(), *v)).collect();
        assert_eq!(
            pairs,
            vec![
                ("a".to_owned(), 1),
                ("b".to_owned(), 20),
                ("c".to_owned(), 3),
            ]
        );

        assert_eq!(map.remove("b"), Some(20));
        assert_eq!(map.remove("b"), None);
        assert_eq!(map.len(), 2);

        let mut int_map = BagBTreeMap::new();
        int_map.insert(2, "two".to_owned());
        int_map.insert(1, "one".to_owned());
        assert_eq!(int_map.get(1), Some("one".to_owned()));
        assert!(int_map.contains(2));
        let owned: Vec<(i32, String)> = int_map.into_iter().collect();
        assert_eq!(owned, vec![(1, "one".to_owned()), (2, "two".to_owned())]);
    }

    #[test]
    fn iter_helpers_cover_closures_and_sequences() {
        let nums = vec![3, 1, 4, 1, 5];
        assert_eq!(iter_sorted(&nums), vec![1, 1, 3, 4, 5]);
        assert_eq!(iter_reversed(&nums), vec![5, 1, 4, 1, 3]);
        assert_eq!(iter_sum_int(&nums), 14);
        assert_eq!(iter_sum_f64(&[1.5, 2.5, 3.0]), 7.0);
        assert_eq!(iter_enumerate(&["a", "b"]), vec![(0, "a"), (1, "b")]);
        assert_eq!(iter_zip(&[1, 2, 3], &["x", "y"]), vec![(1, "x"), (2, "y")]);

        let offset = 10;
        assert_eq!(iter_map(&[1, 2, 3], |x| x + offset), vec![11, 12, 13]);
        assert_eq!(iter_filter(&[1, 2, 3, 4], |x| x % 2 == 0), vec![2, 4]);
        assert!(iter_any(&[1, 2, 3], |x| x == 3));
        assert!(!iter_any(&[1, 2, 3], |x| x > 10));
        assert!(iter_all(&[2, 4, 6], |x| x % 2 == 0));
        assert!(!iter_all(&[2, 3, 6], |x| x % 2 == 0));
        assert_eq!(iter_chunks(&[1, 2, 3, 4, 5], 2), vec![vec![1, 2], vec![3, 4], vec![5]]);
        assert!(iter_chunks(&[1, 2], 0).is_empty());
        assert_eq!(iter_fold(&[1, 2, 3, 4], 0, |acc, x| acc + x), 10);
    }

    #[test]
    fn math_parse_and_str_helpers_work() {
        assert!((MATH_TAU - std::f64::consts::TAU).abs() < 1e-12);
        assert!(math_sin(0.0).abs() < 1e-12);
        assert!((math_cos(0.0) - 1.0).abs() < 1e-12);
        assert!(math_tan(0.0).abs() < 1e-12);
        assert!(math_asin(0.0).abs() < 1e-12);
        assert!((math_acos(1.0)).abs() < 1e-12);
        assert!(math_atan(0.0).abs() < 1e-12);
        assert!((math_atan2(1.0, 1.0) - std::f64::consts::FRAC_PI_4).abs() < 1e-12);
        assert!((math_ln(std::f64::consts::E) - 1.0).abs() < 1e-12);
        assert!((math_log10(100.0) - 2.0).abs() < 1e-12);
        assert!((math_log2(8.0) - 3.0).abs() < 1e-12);
        assert!((math_exp(0.0) - 1.0).abs() < 1e-12);
        assert_eq!(math_floor(3.9), 3.0);
        assert_eq!(math_ceil(3.1), 4.0);
        assert_eq!(math_round(3.6), 4.0);
        assert_eq!(math_pow_f64(2.0, 3.0), 8.0);
        assert_eq!(math_abs_f64(-2.5), 2.5);
        assert_eq!(math_clamp_int(15, 0, 10), 10);
        assert_eq!(math_clamp_f64(-1.5, 0.0, 1.0), 0.0);

        assert_eq!(parse_int(" 42 ").unwrap(), 42);
        assert!(parse_int("abc").is_err());
        assert_eq!(parse_i64("9000000000").unwrap(), 9_000_000_000);
        assert!(parse_i64("nope").is_err());
        assert!((parse_f64("3.5").unwrap() - 3.5).abs() < 1e-12);
        assert!(parse_f64("nan_bad").is_err());
        assert!(parse_bool("true").unwrap());
        assert!(!parse_bool(" false ").unwrap());
        assert!(parse_bool("yes").is_err());

        assert_eq!(str_replace("foo bar foo", "foo", "baz"), "baz bar baz");
        assert!(str_starts_with("baguette", "bag"));
        assert!(str_ends_with("baguette", "ette"));
        assert!(str_contains("baguette", "guet"));
        assert_eq!(str_to_lower("HeLLo"), "hello");
        assert_eq!(str_to_upper("HeLLo"), "HELLO");
        assert_eq!(str_lines("a\nb\r\nc"), vec!["a", "b", "c"]);
        assert_eq!(str_split("a,b,c", ","), vec!["a", "b", "c"]);
        assert_eq!(str_trim("  hi \n"), "hi");
        assert_eq!(str_repeat("ab", 3), "ababab");
        assert_eq!(str_repeat("ab", 0), "");
    }
}
