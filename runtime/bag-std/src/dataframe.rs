//! Lane 3 (`lib-dataframe`) runtime implementation: `std.dataframe`
//! (`DataFrame`, `Series`, `Row`, `GroupBy`, joins, CSV/JSON I/O).
//!
//! Zero external dependencies — built purely on Rust `std` and `crate::data` CSV/JSON helpers.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::data::{csv_parse, csv_stringify, json_escape_string, json_parse, JsonValue};
use crate::errors::{CsvError, IoError, JsonError};
use crate::ndarray::NdArray;
use crate::prelude::BagLen;

// ===========================================================================
// Columnar Storage & CellValue
// ===========================================================================

/// Internal columnar storage for a [`Series`].
#[derive(Clone, Debug, PartialEq)]
enum SeriesData {
    Int(Vec<i32>),
    Float(Vec<f64>),
    Str(Vec<String>),
    Bool(Vec<bool>),
}

/// Scalar cell value stored inside a [`Row`] for closure-based filtering.
#[derive(Clone, Debug, PartialEq)]
enum CellValue {
    Int(i32),
    Float(f64),
    Str(String),
    Bool(bool),
}

// ===========================================================================
// Series
// ===========================================================================

/// Typed, named columnar vector exposed to Baguette as `std.dataframe.Series`.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    name: String,
    data: Arc<SeriesData>,
}

impl Series {
    #[inline]
    fn with_data(name: impl Into<String>, data: SeriesData) -> Self {
        Self {
            name: name.into(),
            data: Arc::new(data),
        }
    }

    /// Constructs an `int` (`i32`) series.
    #[inline]
    pub fn from_ints(name: &str, vals: &[i32]) -> Self {
        Self::with_data(name, SeriesData::Int(vals.to_vec()))
    }

    /// Constructs a `f64` series.
    #[inline]
    pub fn from_floats(name: &str, vals: &[f64]) -> Self {
        Self::with_data(name, SeriesData::Float(vals.to_vec()))
    }

    /// Constructs a `str` (`String`) series.
    #[inline]
    pub fn from_strs(name: &str, vals: &[String]) -> Self {
        Self::with_data(name, SeriesData::Str(vals.to_vec()))
    }

    /// Constructs a `bool` series.
    #[inline]
    pub fn from_bools(name: &str, vals: &[bool]) -> Self {
        Self::with_data(name, SeriesData::Bool(vals.to_vec()))
    }

    /// Returns the column name of this series.
    #[inline]
    pub fn name(&self) -> String {
        self.name.clone()
    }

    /// Returns a clone of this series with a new column name (O(1) zero-copy).
    #[inline]
    pub fn rename(&self, new_name: &str) -> Self {
        Self {
            name: new_name.to_owned(),
            data: Arc::clone(&self.data),
        }
    }

    /// Returns the data type label (`"int"`, `"f64"`, `"str"`, or `"bool"`).
    #[inline]
    pub fn dtype(&self) -> String {
        match self.data.as_ref() {
            SeriesData::Int(_) => "int".to_owned(),
            SeriesData::Float(_) => "f64".to_owned(),
            SeriesData::Str(_) => "str".to_owned(),
            SeriesData::Bool(_) => "bool".to_owned(),
        }
    }

    /// Returns the number of elements in this series as `i32`.
    #[inline]
    pub fn len(&self) -> i32 {
        self.len_usize() as i32
    }

    #[inline]
    fn len_usize(&self) -> usize {
        match self.data.as_ref() {
            SeriesData::Int(v) => v.len(),
            SeriesData::Float(v) => v.len(),
            SeriesData::Str(v) => v.len(),
            SeriesData::Bool(v) => v.len(),
        }
    }

    /// Returns `true` if this series has zero elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len_usize() == 0
    }

    /// Returns the `i32` value at `idx`, or `None` if out of bounds or not an `int` series.
    #[inline]
    pub fn get_int(&self, idx: i32) -> Option<i32> {
        let i = usize::try_from(idx).ok()?;
        match self.data.as_ref() {
            SeriesData::Int(v) => v.get(i).copied(),
            _ => None,
        }
    }

    /// Returns the `f64` value at `idx` (widening `int` to `f64`), or `None` if out of bounds or non-numeric.
    #[inline]
    pub fn get_f64(&self, idx: i32) -> Option<f64> {
        let i = usize::try_from(idx).ok()?;
        match self.data.as_ref() {
            SeriesData::Float(v) => v.get(i).copied(),
            SeriesData::Int(v) => v.get(i).map(|&x| f64::from(x)),
            _ => None,
        }
    }

    /// Returns the `String` value at `idx`, or `None` if out of bounds or not a `str` series.
    #[inline]
    pub fn get_str(&self, idx: i32) -> Option<String> {
        let i = usize::try_from(idx).ok()?;
        match self.data.as_ref() {
            SeriesData::Str(v) => v.get(i).cloned(),
            _ => None,
        }
    }

    /// Returns the `bool` value at `idx`, or `None` if out of bounds or not a `bool` series.
    #[inline]
    pub fn get_bool(&self, idx: i32) -> Option<bool> {
        let i = usize::try_from(idx).ok()?;
        match self.data.as_ref() {
            SeriesData::Bool(v) => v.get(i).copied(),
            _ => None,
        }
    }

    /// Converts all elements to `Vec<f64>`.
    pub fn to_f64_list(&self) -> Vec<f64> {
        match self.data.as_ref() {
            SeriesData::Float(v) => v.clone(),
            SeriesData::Int(v) => v.iter().map(|&x| f64::from(x)).collect(),
            SeriesData::Bool(v) => v.iter().map(|&b| if b { 1.0 } else { 0.0 }).collect(),
            SeriesData::Str(v) => v
                .iter()
                .map(|s| s.trim().parse::<f64>().unwrap_or(0.0))
                .collect(),
        }
    }

    /// Converts all elements to `Vec<i32>`.
    pub fn to_i32_list(&self) -> Vec<i32> {
        match self.data.as_ref() {
            SeriesData::Int(v) => v.clone(),
            SeriesData::Float(v) => v.iter().map(|&x| x as i32).collect(),
            SeriesData::Bool(v) => v.iter().map(|&b| i32::from(b)).collect(),
            SeriesData::Str(v) => v
                .iter()
                .map(|s| s.trim().parse::<i32>().unwrap_or(0))
                .collect(),
        }
    }

    /// Converts all elements to `Vec<String>`.
    pub fn to_str_list(&self) -> Vec<String> {
        match self.data.as_ref() {
            SeriesData::Str(v) => v.clone(),
            SeriesData::Int(v) => v.iter().map(ToString::to_string).collect(),
            SeriesData::Float(v) => v.iter().map(format_f64).collect(),
            SeriesData::Bool(v) => v.iter().map(ToString::to_string).collect(),
        }
    }

    /// Converts all numeric/boolean/parseable elements of this series into a 1D [`NdArray`].
    pub fn to_ndarray(&self) -> NdArray {
        let vals = self.to_f64_list();
        let len = vals.len();
        NdArray::from_vec_shape(vals, vec![len])
    }

    /// Returns the sum of all numeric elements as `f64` (`0.0` for empty or string series).
    pub fn sum(&self) -> f64 {
        match self.data.as_ref() {
            SeriesData::Int(v) => v.iter().map(|&x| f64::from(x)).sum(),
            SeriesData::Float(v) => v.iter().copied().sum(),
            SeriesData::Bool(v) => v.iter().filter(|&&b| b).count() as f64,
            SeriesData::Str(_) => 0.0,
        }
    }

    /// Returns the arithmetic mean of all numeric elements as `f64` (`0.0` for empty or string series).
    pub fn mean(&self) -> f64 {
        let n = self.len_usize();
        if n == 0 || matches!(self.data.as_ref(), SeriesData::Str(_)) {
            return 0.0;
        }
        self.sum() / (n as f64)
    }

    /// Returns the minimum numeric value as `f64` (`0.0` for empty or string series).
    pub fn min(&self) -> f64 {
        match self.data.as_ref() {
            SeriesData::Int(v) => v.iter().copied().min().map_or(0.0, f64::from),
            SeriesData::Float(v) => v
                .iter()
                .copied()
                .min_by(f64::total_cmp)
                .unwrap_or(0.0),
            SeriesData::Bool(v) => {
                if v.is_empty() || v.iter().any(|&b| !b) {
                    0.0
                } else {
                    1.0
                }
            }
            SeriesData::Str(_) => 0.0,
        }
    }

    /// Returns the maximum numeric value as `f64` (`0.0` for empty or string series).
    pub fn max(&self) -> f64 {
        match self.data.as_ref() {
            SeriesData::Int(v) => v.iter().copied().max().map_or(0.0, f64::from),
            SeriesData::Float(v) => v
                .iter()
                .copied()
                .max_by(f64::total_cmp)
                .unwrap_or(0.0),
            SeriesData::Bool(v) => {
                if v.iter().any(|&b| b) {
                    1.0
                } else {
                    0.0
                }
            }
            SeriesData::Str(_) => 0.0,
        }
    }

    /// Returns unique string representations in first-seen order.
    pub fn unique_strs(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for s in self.to_str_list() {
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
        out
    }

    // -- Internal helpers --

    fn cell_at(&self, idx: usize) -> CellValue {
        match self.data.as_ref() {
            SeriesData::Int(v) => CellValue::Int(v[idx]),
            SeriesData::Float(v) => CellValue::Float(v[idx]),
            SeriesData::Str(v) => CellValue::Str(v[idx].clone()),
            SeriesData::Bool(v) => CellValue::Bool(v[idx]),
        }
    }

    fn format_cell(&self, idx: usize) -> String {
        match self.data.as_ref() {
            SeriesData::Int(v) => v[idx].to_string(),
            SeriesData::Float(v) => format_f64(&v[idx]),
            SeriesData::Str(v) => v[idx].clone(),
            SeriesData::Bool(v) => v[idx].to_string(),
        }
    }

    fn write_json_cell(&self, idx: usize, out: &mut String) {
        match self.data.as_ref() {
            SeriesData::Int(v) => out.push_str(&v[idx].to_string()),
            SeriesData::Float(v) => {
                let f = v[idx];
                if f.is_finite() {
                    let s = f.to_string();
                    out.push_str(&s);
                    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                        out.push_str(".0");
                    }
                } else {
                    out.push_str("null");
                }
            }
            SeriesData::Str(v) => out.push_str(&json_escape_string(&v[idx])),
            SeriesData::Bool(v) => out.push_str(if v[idx] { "true" } else { "false" }),
        }
    }

    fn take_indices(&self, indices: &[usize]) -> Self {
        let data = match self.data.as_ref() {
            SeriesData::Int(v) => SeriesData::Int(indices.iter().map(|&i| v[i]).collect()),
            SeriesData::Float(v) => SeriesData::Float(indices.iter().map(|&i| v[i]).collect()),
            SeriesData::Str(v) => SeriesData::Str(indices.iter().map(|&i| v[i].clone()).collect()),
            SeriesData::Bool(v) => SeriesData::Bool(indices.iter().map(|&i| v[i]).collect()),
        };
        Self::with_data(&self.name, data)
    }

    fn take_opt_indices(&self, indices: &[Option<usize>]) -> Self {
        let data = match self.data.as_ref() {
            SeriesData::Int(v) => {
                SeriesData::Int(indices.iter().map(|opt| opt.map_or(0, |i| v[i])).collect())
            }
            SeriesData::Float(v) => SeriesData::Float(
                indices
                    .iter()
                    .map(|opt| opt.map_or(0.0, |i| v[i]))
                    .collect(),
            ),
            SeriesData::Str(v) => SeriesData::Str(
                indices
                    .iter()
                    .map(|opt| opt.map_or_else(String::new, |i| v[i].clone()))
                    .collect(),
            ),
            SeriesData::Bool(v) => SeriesData::Bool(
                indices
                    .iter()
                    .map(|opt| opt.is_some_and(|i| v[i]))
                    .collect(),
            ),
        };
        Self::with_data(&self.name, data)
    }

    fn slice(&self, start: usize, end: usize) -> Self {
        let len = self.len_usize();
        let s = start.min(len);
        let e = end.min(len).max(s);
        let data = match self.data.as_ref() {
            SeriesData::Int(v) => SeriesData::Int(v[s..e].to_vec()),
            SeriesData::Float(v) => SeriesData::Float(v[s..e].to_vec()),
            SeriesData::Str(v) => SeriesData::Str(v[s..e].to_vec()),
            SeriesData::Bool(v) => SeriesData::Bool(v[s..e].to_vec()),
        };
        Self::with_data(&self.name, data)
    }

    fn empty_like(&self) -> Self {
        let data = match self.data.as_ref() {
            SeriesData::Int(_) => SeriesData::Int(Vec::new()),
            SeriesData::Float(_) => SeriesData::Float(Vec::new()),
            SeriesData::Str(_) => SeriesData::Str(Vec::new()),
            SeriesData::Bool(_) => SeriesData::Bool(Vec::new()),
        };
        Self::with_data(&self.name, data)
    }

    fn compare_rows(&self, a: usize, b: usize) -> std::cmp::Ordering {
        match self.data.as_ref() {
            SeriesData::Int(v) => v[a].cmp(&v[b]),
            SeriesData::Float(v) => v[a].total_cmp(&v[b]),
            SeriesData::Str(v) => v[a].cmp(&v[b]),
            SeriesData::Bool(v) => v[a].cmp(&v[b]),
        }
    }

    fn f64_at(&self, idx: usize) -> f64 {
        match self.data.as_ref() {
            SeriesData::Int(v) => f64::from(v[idx]),
            SeriesData::Float(v) => v[idx],
            SeriesData::Bool(v) => if v[idx] { 1.0 } else { 0.0 },
            SeriesData::Str(_) => 0.0,
        }
    }
}

impl BagLen for Series {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl fmt::Display for Series {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Series({}, dtype={}, len={})",
            self.name,
            self.dtype(),
            self.len_usize()
        )
    }
}

/// Zero-copy owned constructor for Baguette `Series.from_ints` (`List[int]`).
#[inline]
pub fn series_from_ints_owned(name: &str, vals: Vec<i32>) -> Series {
    Series::with_data(name, SeriesData::Int(vals))
}

/// Zero-copy owned constructor for Baguette `Series.from_floats` (`List[f64]`).
#[inline]
pub fn series_from_floats_owned(name: &str, vals: Vec<f64>) -> Series {
    Series::with_data(name, SeriesData::Float(vals))
}

/// Zero-copy owned constructor for Baguette `Series.from_strs` (`List[str]`).
#[inline]
pub fn series_from_strs_owned(name: &str, vals: Vec<String>) -> Series {
    Series::with_data(name, SeriesData::Str(vals))
}

/// Zero-copy owned constructor for Baguette `Series.from_bools` (`List[bool]`).
#[inline]
pub fn series_from_bools_owned(name: &str, vals: Vec<bool>) -> Series {
    Series::with_data(name, SeriesData::Bool(vals))
}

/// Zero-copy owned constructor for Baguette `DataFrame.from_series` (`List[Series]`).
pub fn dataframe_from_series_owned(cols: Vec<Series>) -> Result<DataFrame, CsvError> {
    if cols.is_empty() {
        return Ok(DataFrame::new());
    }
    let expected_len = cols[0].len_usize();
    let mut seen = HashSet::with_capacity(cols.len());
    for col in &cols {
        if !seen.insert(col.name.as_str()) {
            return Err(CsvError::new(format!(
                "duplicate column name `{}` in DataFrame",
                col.name
            )));
        }
        if col.len_usize() != expected_len {
            return Err(CsvError::new(format!(
                "column `{}` has length {}, expected {}",
                col.name,
                col.len_usize(),
                expected_len
            )));
        }
    }
    Ok(DataFrame { columns: cols })
}

// ===========================================================================
// Series Vectorized Operators (distinct rust_fn per StdOpSpec)
// ===========================================================================

/// Elementwise `lhs + rhs` on two numeric `Series`.
pub fn series_add(lhs: &Series, rhs: &Series) -> Series {
    match (lhs.data.as_ref(), rhs.data.as_ref()) {
        (SeriesData::Int(a), SeriesData::Int(b)) => Series::with_data(
            &lhs.name,
            SeriesData::Int(a.iter().zip(b.iter()).map(|(&x, &y)| x + y).collect()),
        ),
        _ => {
            let a = lhs.to_f64_list();
            let b = rhs.to_f64_list();
            Series::with_data(
                &lhs.name,
                SeriesData::Float(a.iter().zip(b.iter()).map(|(&x, &y)| x + y).collect()),
            )
        }
    }
}

/// Elementwise `lhs - rhs` on two numeric `Series`.
pub fn series_sub(lhs: &Series, rhs: &Series) -> Series {
    match (lhs.data.as_ref(), rhs.data.as_ref()) {
        (SeriesData::Int(a), SeriesData::Int(b)) => Series::with_data(
            &lhs.name,
            SeriesData::Int(a.iter().zip(b.iter()).map(|(&x, &y)| x - y).collect()),
        ),
        _ => {
            let a = lhs.to_f64_list();
            let b = rhs.to_f64_list();
            Series::with_data(
                &lhs.name,
                SeriesData::Float(a.iter().zip(b.iter()).map(|(&x, &y)| x - y).collect()),
            )
        }
    }
}

/// Elementwise `lhs * rhs` on two numeric `Series`.
pub fn series_mul(lhs: &Series, rhs: &Series) -> Series {
    match (lhs.data.as_ref(), rhs.data.as_ref()) {
        (SeriesData::Int(a), SeriesData::Int(b)) => Series::with_data(
            &lhs.name,
            SeriesData::Int(a.iter().zip(b.iter()).map(|(&x, &y)| x * y).collect()),
        ),
        _ => {
            let a = lhs.to_f64_list();
            let b = rhs.to_f64_list();
            Series::with_data(
                &lhs.name,
                SeriesData::Float(a.iter().zip(b.iter()).map(|(&x, &y)| x * y).collect()),
            )
        }
    }
}

/// Elementwise `lhs / rhs` on two numeric `Series` (always produces `f64` series).
pub fn series_div(lhs: &Series, rhs: &Series) -> Series {
    let a = lhs.to_f64_list();
    let b = rhs.to_f64_list();
    Series::with_data(
        &lhs.name,
        SeriesData::Float(a.iter().zip(b.iter()).map(|(&x, &y)| x / y).collect()),
    )
}

/// Elementwise `lhs + scalar` (`Series + f64`).
pub fn series_add_scalar(lhs: &Series, scalar: f64) -> Series {
    let vals = lhs.to_f64_list().into_iter().map(|x| x + scalar).collect();
    Series::with_data(&lhs.name, SeriesData::Float(vals))
}

/// Elementwise `lhs - scalar` (`Series - f64`).
pub fn series_sub_scalar(lhs: &Series, scalar: f64) -> Series {
    let vals = lhs.to_f64_list().into_iter().map(|x| x - scalar).collect();
    Series::with_data(&lhs.name, SeriesData::Float(vals))
}

/// Elementwise `lhs * scalar` (`Series * f64`).
pub fn series_mul_scalar(lhs: &Series, scalar: f64) -> Series {
    let vals = lhs.to_f64_list().into_iter().map(|x| x * scalar).collect();
    Series::with_data(&lhs.name, SeriesData::Float(vals))
}

/// Elementwise `lhs / scalar` (`Series / f64`).
pub fn series_div_scalar(lhs: &Series, scalar: f64) -> Series {
    let vals = lhs.to_f64_list().into_iter().map(|x| x / scalar).collect();
    Series::with_data(&lhs.name, SeriesData::Float(vals))
}

/// Elementwise `scalar + rhs` (`f64 + Series`).
pub fn scalar_add_series(scalar: f64, rhs: &Series) -> Series {
    let vals = rhs.to_f64_list().into_iter().map(|x| scalar + x).collect();
    Series::with_data(&rhs.name, SeriesData::Float(vals))
}

/// Elementwise `scalar - rhs` (`f64 - Series`).
pub fn scalar_sub_series(scalar: f64, rhs: &Series) -> Series {
    let vals = rhs.to_f64_list().into_iter().map(|x| scalar - x).collect();
    Series::with_data(&rhs.name, SeriesData::Float(vals))
}

/// Elementwise `scalar * rhs` (`f64 * Series`).
pub fn scalar_mul_series(scalar: f64, rhs: &Series) -> Series {
    let vals = rhs.to_f64_list().into_iter().map(|x| scalar * x).collect();
    Series::with_data(&rhs.name, SeriesData::Float(vals))
}

/// Elementwise `scalar / rhs` (`f64 / Series`).
pub fn scalar_div_series(scalar: f64, rhs: &Series) -> Series {
    let vals = rhs.to_f64_list().into_iter().map(|x| scalar / x).collect();
    Series::with_data(&rhs.name, SeriesData::Float(vals))
}

/// Elementwise unary negation `-series`.
pub fn series_neg(s: &Series) -> Series {
    match s.data.as_ref() {
        SeriesData::Int(v) => {
            Series::with_data(&s.name, SeriesData::Int(v.iter().map(|&x| -x).collect()))
        }
        _ => Series::with_data(
            &s.name,
            SeriesData::Float(s.to_f64_list().into_iter().map(|x| -x).collect()),
        ),
    }
}

// ===========================================================================
// Row
// ===========================================================================

/// Single row view passed by value to closure predicates in [`DataFrame::filter`].
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    cells: Vec<(String, CellValue)>,
}

impl Row {
    fn find(&self, col: &str) -> Option<&CellValue> {
        self.cells
            .iter()
            .find(|(name, _)| name == col)
            .map(|(_, v)| v)
    }

    /// Returns the `i32` value for `col`, or `None` if missing or not an `int`.
    #[inline]
    pub fn get_int(&self, col: &str) -> Option<i32> {
        match self.find(col)? {
            CellValue::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `f64` value for `col` (widening `int` to `f64`), or `None` if missing or non-numeric.
    #[inline]
    pub fn get_f64(&self, col: &str) -> Option<f64> {
        match self.find(col)? {
            CellValue::Float(v) => Some(*v),
            CellValue::Int(v) => Some(f64::from(*v)),
            _ => None,
        }
    }

    /// Returns the `String` value for `col`, or `None` if missing or not a `str`.
    #[inline]
    pub fn get_str(&self, col: &str) -> Option<String> {
        match self.find(col)? {
            CellValue::Str(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// Returns the `bool` value for `col`, or `None` if missing or not a `bool`.
    #[inline]
    pub fn get_bool(&self, col: &str) -> Option<bool> {
        match self.find(col)? {
            CellValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns the `i32` value for `col`, or `default` if missing or not an `int`.
    #[inline]
    pub fn int_or(&self, col: &str, default: i32) -> i32 {
        self.get_int(col).unwrap_or(default)
    }

    /// Returns the `f64` value for `col`, or `default` if missing or non-numeric.
    #[inline]
    pub fn f64_or(&self, col: &str, default: f64) -> f64 {
        self.get_f64(col).unwrap_or(default)
    }

    /// Returns the `String` value for `col`, or `default` if missing or not a `str`.
    #[inline]
    pub fn str_or(&self, col: &str, default: &str) -> String {
        self.get_str(col).unwrap_or_else(|| default.to_owned())
    }
}

// ===========================================================================
// DataFrame
// ===========================================================================

/// Polars-inspired columnar table exposed to Baguette as `std.dataframe.DataFrame`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataFrame {
    columns: Vec<Series>,
}

impl DataFrame {
    /// Creates an empty `DataFrame` with 0 rows and 0 columns.
    #[inline]
    pub fn new() -> Self {
        Self {
            columns: Vec::new(),
        }
    }

    /// Constructs a `DataFrame` from a list of equal-length [`Series`].
    pub fn from_series(cols: &[Series]) -> Result<Self, CsvError> {
        if cols.is_empty() {
            return Ok(Self::new());
        }
        let expected_len = cols[0].len_usize();
        let mut seen = HashSet::with_capacity(cols.len());
        for col in cols {
            if !seen.insert(col.name.as_str()) {
                return Err(CsvError::new(format!(
                    "duplicate column name `{}` in DataFrame",
                    col.name
                )));
            }
            if col.len_usize() != expected_len {
                return Err(CsvError::new(format!(
                    "column `{}` has length {}, expected {}",
                    col.name,
                    col.len_usize(),
                    expected_len
                )));
            }
        }
        Ok(Self {
            columns: cols.to_vec(),
        })
    }

    /// Parses RFC 4180 CSV text into a `DataFrame`, auto-inferring column types (`int` -> `f64` -> `bool` -> `str`).
    pub fn from_csv(text: &str) -> Result<Self, CsvError> {
        let rows = csv_parse(text)?;
        if rows.is_empty() {
            return Ok(Self::new());
        }
        let headers = &rows[0];
        let data_rows = &rows[1..];
        let ncols = headers.len();
        let nrows = data_rows.len();

        let mut columns = Vec::with_capacity(ncols);
        for (c_idx, header) in headers.iter().enumerate() {
            let mut raw_col = Vec::with_capacity(nrows);
            for row in data_rows {
                raw_col.push(row.get(c_idx).map_or("", String::as_str));
            }
            columns.push(infer_series_from_strs(header, &raw_col));
        }

        Ok(Self { columns })
    }

    /// Reads a CSV file from disk and parses it into a `DataFrame`.
    pub fn read_csv(path: &str) -> Result<Self, IoError> {
        let text = std::fs::read_to_string(path).map_err(IoError::from)?;
        Self::from_csv(&text).map_err(|e| IoError::new(e.message))
    }

    /// Serializes this `DataFrame` to RFC 4180 CSV text with a header row.
    pub fn to_csv(&self) -> String {
        if self.columns.is_empty() {
            return String::new();
        }
        let nrows = self.nrows_usize();
        let mut rows = Vec::with_capacity(nrows + 1);
        rows.push(self.columns.iter().map(|c| c.name.clone()).collect());
        for r in 0..nrows {
            let mut row = Vec::with_capacity(self.columns.len());
            for col in &self.columns {
                row.push(col.format_cell(r));
            }
            rows.push(row);
        }
        csv_stringify(&rows)
    }

    /// Serializes this `DataFrame` as a JSON array of row objects.
    pub fn to_json(&self) -> String {
        let nrows = self.nrows_usize();
        let mut out = String::new();
        out.push('[');
        for r in 0..nrows {
            if r > 0 {
                out.push(',');
            }
            out.push('{');
            for (c_idx, col) in self.columns.iter().enumerate() {
                if c_idx > 0 {
                    out.push(',');
                }
                out.push_str(&json_escape_string(&col.name));
                out.push(':');
                col.write_json_cell(r, &mut out);
            }
            out.push('}');
        }
        out.push(']');
        out
    }

    /// Parses a JSON array of row objects into a `DataFrame`, inferring column types.
    pub fn from_json(text: &str) -> Result<Self, JsonError> {
        let val = json_parse(text)?;
        let JsonValue::Array(items) = val else {
            return Err(JsonError::new(
                "DataFrame.from_json expects a JSON array of row objects",
            ));
        };
        if items.is_empty() {
            return Ok(Self::new());
        }

        let mut col_names: Vec<String> = Vec::new();
        let mut col_seen: HashSet<String> = HashSet::new();
        let mut row_maps = Vec::with_capacity(items.len());

        for (idx, item) in items.into_iter().enumerate() {
            let JsonValue::Object(map) = item else {
                return Err(JsonError::new(format!(
                    "DataFrame.from_json: element {idx} is not a JSON object"
                )));
            };
            for key in map.keys() {
                if col_seen.insert(key.clone()) {
                    col_names.push(key.clone());
                }
            }
            row_maps.push(map);
        }

        let mut columns = Vec::with_capacity(col_names.len());
        for name in &col_names {
            let vals: Vec<Option<&JsonValue>> =
                row_maps.iter().map(|m| m.get(name.as_str())).collect();
            columns.push(infer_series_from_json(name, &vals));
        }

        Ok(Self { columns })
    }

    // -- Inspection --

    /// Returns the number of rows as `i32`.
    #[inline]
    pub fn nrows(&self) -> i32 {
        self.nrows_usize() as i32
    }

    #[inline]
    fn nrows_usize(&self) -> usize {
        self.columns.first().map_or(0, Series::len_usize)
    }

    /// Returns the number of columns as `i32`.
    #[inline]
    pub fn ncols(&self) -> i32 {
        self.columns.len() as i32
    }

    /// Returns the column names in order.
    pub fn columns(&self) -> Vec<String> {
        self.columns.iter().map(|c| c.name.clone()).collect()
    }

    /// Returns a clone of the column named `name`, or raises `CsvError` if not found.
    pub fn column(&self, name: &str) -> Result<Series, CsvError> {
        self.columns
            .iter()
            .find(|c| c.name == name)
            .cloned()
            .ok_or_else(|| CsvError::new(format!("column `{name}` not found")))
    }

    /// Returns the first `n` rows as a new `DataFrame`.
    pub fn head(&self, n: i32) -> Self {
        let count = usize::try_from(n).unwrap_or(0);
        let end = count.min(self.nrows_usize());
        Self {
            columns: self.columns.iter().map(|c| c.slice(0, end)).collect(),
        }
    }

    /// Returns the last `n` rows as a new `DataFrame`.
    pub fn tail(&self, n: i32) -> Self {
        let count = usize::try_from(n).unwrap_or(0);
        let nrows = self.nrows_usize();
        let start = nrows.saturating_sub(count);
        Self {
            columns: self.columns.iter().map(|c| c.slice(start, nrows)).collect(),
        }
    }

    /// Renders a human-readable ASCII table representation of this `DataFrame`.
    pub fn pretty(&self) -> String {
        if self.columns.is_empty() {
            return "DataFrame(0x0)".to_owned();
        }
        let nrows = self.nrows_usize();
        let headers: Vec<String> = self
            .columns
            .iter()
            .map(|c| format!("{} ({})", c.name, c.dtype()))
            .collect();
        let mut widths: Vec<usize> = headers.iter().map(String::len).collect();

        let mut grid: Vec<Vec<String>> = Vec::with_capacity(nrows);
        for r in 0..nrows {
            let mut row = Vec::with_capacity(self.columns.len());
            for (c_idx, col) in self.columns.iter().enumerate() {
                let cell = col.format_cell(r);
                if cell.len() > widths[c_idx] {
                    widths[c_idx] = cell.len();
                }
                row.push(cell);
            }
            grid.push(row);
        }

        let mut out = String::new();
        let push_sep = |out: &mut String, widths: &[usize]| {
            out.push('+');
            for &w in widths {
                for _ in 0..(w + 2) {
                    out.push('-');
                }
                out.push('+');
            }
            out.push('\n');
        };

        push_sep(&mut out, &widths);
        out.push('|');
        for (i, h) in headers.iter().enumerate() {
            out.push(' ');
            out.push_str(h);
            for _ in h.len()..widths[i] {
                out.push(' ');
            }
            out.push_str(" |");
        }
        out.push('\n');
        push_sep(&mut out, &widths);

        for row in &grid {
            out.push('|');
            for (i, cell) in row.iter().enumerate() {
                out.push(' ');
                out.push_str(cell);
                for _ in cell.len()..widths[i] {
                    out.push(' ');
                }
                out.push_str(" |");
            }
            out.push('\n');
        }
        push_sep(&mut out, &widths);
        out
    }

    /// Returns a summary `DataFrame` with per-column statistics (`column`, `dtype`, `count`, `sum`, `mean`, `min`, `max`).
    pub fn describe(&self) -> Self {
        let mut col_names = Vec::with_capacity(self.columns.len());
        let mut dtypes = Vec::with_capacity(self.columns.len());
        let mut counts = Vec::with_capacity(self.columns.len());
        let mut sums = Vec::with_capacity(self.columns.len());
        let mut means = Vec::with_capacity(self.columns.len());
        let mut mins = Vec::with_capacity(self.columns.len());
        let mut maxs = Vec::with_capacity(self.columns.len());

        for col in &self.columns {
            col_names.push(col.name.clone());
            dtypes.push(col.dtype());
            counts.push(col.len());
            sums.push(col.sum());
            means.push(col.mean());
            mins.push(col.min());
            maxs.push(col.max());
        }

        Self {
            columns: vec![
                Series::from_strs("column", &col_names),
                Series::from_strs("dtype", &dtypes),
                Series::from_ints("count", &counts),
                Series::from_floats("sum", &sums),
                Series::from_floats("mean", &means),
                Series::from_floats("min", &mins),
                Series::from_floats("max", &maxs),
            ],
        }
    }

    // -- Columnar Transforms --

    /// Returns a new `DataFrame` with `s` replacing any existing column of the same name, or appended.
    pub fn with_column(&self, s: &Series) -> Self {
        let mut cols = self.columns.clone();
        if let Some(existing) = cols.iter_mut().find(|c| c.name == s.name) {
            *existing = s.clone();
        } else {
            cols.push(s.clone());
        }
        Self { columns: cols }
    }

    /// Selects a subset of columns by name in the requested order.
    pub fn select(&self, cols: &[String]) -> Result<Self, CsvError> {
        let mut out = Vec::with_capacity(cols.len());
        for name in cols {
            out.push(self.column(name)?);
        }
        Ok(Self { columns: out })
    }

    /// Returns a new `DataFrame` with column `col` removed (no-op if absent).
    pub fn drop(&self, col: &str) -> Self {
        Self {
            columns: self
                .columns
                .iter()
                .filter(|c| c.name != col)
                .cloned()
                .collect(),
        }
    }

    /// Returns a new `DataFrame` with column `old` renamed to `new` (no-op if absent).
    pub fn rename(&self, old: &str, new: &str) -> Self {
        Self {
            columns: self
                .columns
                .iter()
                .map(|c| {
                    if c.name == old {
                        c.rename(new)
                    } else {
                        c.clone()
                    }
                })
                .collect(),
        }
    }

    /// Filters rows using a closure predicate receiving each [`Row`] by value.
    pub fn filter(&self, mut pred: impl FnMut(Row) -> bool) -> Self {
        let nrows = self.nrows_usize();
        let mut keep = Vec::new();
        for r in 0..nrows {
            let cells = self
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.cell_at(r)))
                .collect();
            if pred(Row { cells }) {
                keep.push(r);
            }
        }
        self.take_indices(&keep)
    }

    /// Fast vectorized filter keeping rows where numeric column `col > threshold` (zero per-row allocation).
    #[inline]
    pub fn filter_gt_f64(&self, col: &str, threshold: f64) -> Self {
        let Some(target) = self.columns.iter().find(|c| c.name == col) else {
            return self.empty_with_schema();
        };
        let mut keep = Vec::with_capacity(target.len_usize() / 2);
        match target.data.as_ref() {
            SeriesData::Float(v) => {
                for (i, &val) in v.iter().enumerate() {
                    if val > threshold {
                        keep.push(i);
                    }
                }
            }
            SeriesData::Int(v) => {
                for (i, &val) in v.iter().enumerate() {
                    if f64::from(val) > threshold {
                        keep.push(i);
                    }
                }
            }
            _ => return self.empty_with_schema(),
        }
        self.take_indices(&keep)
    }

    /// Fast vectorized filter keeping rows where column `col == value` (zero per-row allocation).
    pub fn filter_eq_str(&self, col: &str, value: &str) -> Self {
        let Some(target) = self.columns.iter().find(|c| c.name == col) else {
            return self.empty_with_schema();
        };
        let mut keep = Vec::new();
        match target.data.as_ref() {
            SeriesData::Str(v) => {
                for (i, val) in v.iter().enumerate() {
                    if val == value {
                        keep.push(i);
                    }
                }
            }
            _ => {
                let nrows = self.nrows_usize();
                for i in 0..nrows {
                    if target.format_cell(i) == value {
                        keep.push(i);
                    }
                }
            }
        }
        self.take_indices(&keep)
    }

    /// Returns a new `DataFrame` stably sorted by column `col`.
    pub fn sort_by(&self, col: &str, ascending: bool) -> Self {
        let Some(target) = self.columns.iter().find(|c| c.name == col) else {
            return self.clone();
        };
        let mut indices: Vec<usize> = (0..self.nrows_usize()).collect();
        indices.sort_by(|&a, &b| {
            let ord = target.compare_rows(a, b);
            if ascending {
                ord
            } else {
                ord.reverse()
            }
        });
        self.take_indices(&indices)
    }

    /// Returns at most the first `n` rows (alias for [`DataFrame::head`]).
    #[inline]
    pub fn limit(&self, n: i32) -> Self {
        self.head(n)
    }

    /// Keeps the first row for each distinct value in column `col`, preserving order.
    pub fn unique(&self, col: &str) -> Self {
        let Some(target) = self.columns.iter().find(|c| c.name == col) else {
            return self.clone();
        };
        let nrows = self.nrows_usize();
        let mut seen = HashSet::new();
        let mut keep = Vec::new();
        for i in 0..nrows {
            let key = target.format_cell(i);
            if seen.insert(key) {
                keep.push(i);
            }
        }
        self.take_indices(&keep)
    }

    // -- Grouping & Joins --

    /// Groups rows by distinct values in column `col` (preserving first-seen group order).
    pub fn group_by(&self, col: &str) -> GroupBy {
        GroupBy {
            df: self.clone(),
            key_col: col.to_owned(),
        }
    }

    /// Performs an inner hash join with `other` on column `on_col`.
    pub fn inner_join(&self, other: &DataFrame, on_col: &str) -> Self {
        let (Some(left_key), Some(right_key)) = (
            self.columns.iter().find(|c| c.name == on_col),
            other.columns.iter().find(|c| c.name == on_col),
        ) else {
            return Self::new();
        };

        let right_index = build_key_index(right_key);
        let mut left_rows = Vec::new();
        let mut right_rows = Vec::new();

        for l_idx in 0..self.nrows_usize() {
            let key = left_key.format_cell(l_idx);
            if let Some(matches) = right_index.get(&key) {
                for &r_idx in matches {
                    left_rows.push(l_idx);
                    right_rows.push(r_idx);
                }
            }
        }

        let left_names: HashSet<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        let mut out_cols = Vec::with_capacity(self.columns.len() + other.columns.len());
        for col in &self.columns {
            out_cols.push(col.take_indices(&left_rows));
        }
        for col in &other.columns {
            if col.name == on_col {
                continue;
            }
            let mut taken = col.take_indices(&right_rows);
            if left_names.contains(col.name.as_str()) {
                taken.name = format!("{}_right", col.name);
            }
            out_cols.push(taken);
        }

        Self { columns: out_cols }
    }

    /// Performs a left hash join with `other` on column `on_col`.
    /// Unmatched right-side columns are filled with type defaults (`0`, `0.0`, `""`, `false`).
    pub fn left_join(&self, other: &DataFrame, on_col: &str) -> Self {
        let (Some(left_key), Some(right_key)) = (
            self.columns.iter().find(|c| c.name == on_col),
            other.columns.iter().find(|c| c.name == on_col),
        ) else {
            return self.clone();
        };

        let right_index = build_key_index(right_key);
        let mut left_rows = Vec::new();
        let mut right_rows: Vec<Option<usize>> = Vec::new();

        for l_idx in 0..self.nrows_usize() {
            let key = left_key.format_cell(l_idx);
            if let Some(matches) = right_index.get(&key) {
                for &r_idx in matches {
                    left_rows.push(l_idx);
                    right_rows.push(Some(r_idx));
                }
            } else {
                left_rows.push(l_idx);
                right_rows.push(None);
            }
        }

        let left_names: HashSet<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        let mut out_cols = Vec::with_capacity(self.columns.len() + other.columns.len());
        for col in &self.columns {
            out_cols.push(col.take_indices(&left_rows));
        }
        for col in &other.columns {
            if col.name == on_col {
                continue;
            }
            let mut taken = col.take_opt_indices(&right_rows);
            if left_names.contains(col.name.as_str()) {
                taken.name = format!("{}_right", col.name);
            }
            out_cols.push(taken);
        }

        Self { columns: out_cols }
    }

    // -- Internal helpers --

    fn take_indices(&self, indices: &[usize]) -> Self {
        Self {
            columns: self
                .columns
                .iter()
                .map(|c| c.take_indices(indices))
                .collect(),
        }
    }

    fn empty_with_schema(&self) -> Self {
        Self {
            columns: self.columns.iter().map(Series::empty_like).collect(),
        }
    }
}

impl fmt::Display for DataFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.pretty())
    }
}

// ===========================================================================
// GroupBy
// ===========================================================================

/// Grouped view over a [`DataFrame`] supporting columnar aggregations.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupBy {
    df: DataFrame,
    key_col: String,
}

impl GroupBy {
    /// Single-pass row fold grouped by `self.key_col` without allocating per-group index vectors.
    #[inline]
    fn fold_rows<S: Copy>(
        &self,
        mut init: impl FnMut(usize) -> S,
        mut step: impl FnMut(&mut S, usize),
    ) -> Option<(&Series, Vec<usize>, Vec<S>)> {
        let key_series = self.df.columns.iter().find(|c| c.name == self.key_col)?;
        let nrows = self.df.nrows_usize();
        let cap = nrows.min(64);
        let mut rep_indices: Vec<usize> = Vec::with_capacity(cap);
        let mut states: Vec<S> = Vec::with_capacity(cap);

        match key_series.data.as_ref() {
            SeriesData::Str(v) => {
                let mut key_to_group: HashMap<&str, usize> = HashMap::with_capacity(cap);
                for (r, key) in v.iter().enumerate() {
                    if let Some(&g_idx) = key_to_group.get(key.as_str()) {
                        step(&mut states[g_idx], r);
                    } else {
                        let g_idx = rep_indices.len();
                        key_to_group.insert(key.as_str(), g_idx);
                        rep_indices.push(r);
                        states.push(init(r));
                    }
                }
            }
            SeriesData::Int(v) => {
                let mut key_to_group: HashMap<i32, usize> = HashMap::with_capacity(cap);
                for (r, &key) in v.iter().enumerate() {
                    if let Some(&g_idx) = key_to_group.get(&key) {
                        step(&mut states[g_idx], r);
                    } else {
                        let g_idx = rep_indices.len();
                        key_to_group.insert(key, g_idx);
                        rep_indices.push(r);
                        states.push(init(r));
                    }
                }
            }
            SeriesData::Bool(v) => {
                let mut key_to_group: HashMap<bool, usize> = HashMap::with_capacity(2);
                for (r, &key) in v.iter().enumerate() {
                    if let Some(&g_idx) = key_to_group.get(&key) {
                        step(&mut states[g_idx], r);
                    } else {
                        let g_idx = rep_indices.len();
                        key_to_group.insert(key, g_idx);
                        rep_indices.push(r);
                        states.push(init(r));
                    }
                }
            }
            SeriesData::Float(_) => {
                let mut key_to_group: HashMap<String, usize> = HashMap::with_capacity(cap);
                for r in 0..nrows {
                    let key = key_series.format_cell(r);
                    if let Some(&g_idx) = key_to_group.get(&key) {
                        step(&mut states[g_idx], r);
                    } else {
                        let g_idx = rep_indices.len();
                        key_to_group.insert(key, g_idx);
                        rep_indices.push(r);
                        states.push(init(r));
                    }
                }
            }
        }
        Some((key_series, rep_indices, states))
    }

    /// Counts rows in each group, returning columns `[key_col, "count"]`.
    pub fn count(&self) -> DataFrame {
        let Some((key_series, rep_indices, counts)) = self.fold_rows(|_| 1_i32, |c, _| *c += 1)
        else {
            return DataFrame::new();
        };
        let keys = key_series.take_indices(&rep_indices);
        DataFrame {
            columns: vec![keys, series_from_ints_owned("count", counts)],
        }
    }

    /// Sums numeric column `val_col` within each group, returning `[key_col, val_col]`.
    pub fn sum(&self, val_col: &str) -> DataFrame {
        self.agg_f64_fold(val_col, |v| v, |acc, v| *acc += v, |acc| acc)
    }

    /// Computes the mean of numeric column `val_col` within each group, returning `[key_col, val_col]`.
    pub fn mean(&self, val_col: &str) -> DataFrame {
        self.agg_f64_fold(
            val_col,
            |v| (v, 1usize),
            |acc, v| {
                acc.0 += v;
                acc.1 += 1;
            },
            |(sum, count)| sum / (count as f64),
        )
    }

    /// Computes the minimum of numeric column `val_col` within each group, returning `[key_col, val_col]`.
    pub fn min(&self, val_col: &str) -> DataFrame {
        self.agg_f64_fold(
            val_col,
            |v| v,
            |acc, v| {
                if v.total_cmp(acc).is_lt() {
                    *acc = v;
                }
            },
            |acc| acc,
        )
    }

    /// Computes the maximum of numeric column `val_col` within each group, returning `[key_col, val_col]`.
    pub fn max(&self, val_col: &str) -> DataFrame {
        self.agg_f64_fold(
            val_col,
            |v| v,
            |acc, v| {
                if v.total_cmp(acc).is_gt() {
                    *acc = v;
                }
            },
            |acc| acc,
        )
    }

    fn agg_f64_fold<S: Copy>(
        &self,
        val_col: &str,
        init_fn: fn(f64) -> S,
        step_fn: fn(&mut S, f64),
        finish_fn: fn(S) -> f64,
    ) -> DataFrame {
        let Some(val_series) = self.df.columns.iter().find(|c| c.name == val_col) else {
            return DataFrame::new();
        };
        let folded = match val_series.data.as_ref() {
            SeriesData::Float(vf) => self.fold_rows(|r| init_fn(vf[r]), |acc, r| step_fn(acc, vf[r])),
            SeriesData::Int(vi) => self.fold_rows(
                |r| init_fn(f64::from(vi[r])),
                |acc, r| step_fn(acc, f64::from(vi[r])),
            ),
            _ => self.fold_rows(
                |r| init_fn(val_series.f64_at(r)),
                |acc, r| step_fn(acc, val_series.f64_at(r)),
            ),
        };
        let Some((key_series, rep_indices, states)) = folded else {
            return DataFrame::new();
        };
        let keys = key_series.take_indices(&rep_indices);
        let vals: Vec<f64> = states.into_iter().map(finish_fn).collect();
        DataFrame {
            columns: vec![keys, series_from_floats_owned(val_col, vals)],
        }
    }
}

// ===========================================================================
// Type Inference & Formatting Helpers
// ===========================================================================

fn infer_series_from_strs(name: &str, raw: &[&str]) -> Series {
    if raw.is_empty() {
        return Series::from_strs(name, &[]);
    }

    // 1. Try i32
    let mut ints = Vec::with_capacity(raw.len());
    let mut all_int = true;
    for &cell in raw {
        match cell.trim().parse::<i32>() {
            Ok(v) => ints.push(v),
            Err(_) => {
                all_int = false;
                break;
            }
        }
    }
    if all_int {
        return Series::with_data(name, SeriesData::Int(ints));
    }

    // 2. Try f64
    let mut floats = Vec::with_capacity(raw.len());
    let mut all_float = true;
    for &cell in raw {
        match cell.trim().parse::<f64>() {
            Ok(v) if v.is_finite() => floats.push(v),
            _ => {
                all_float = false;
                break;
            }
        }
    }
    if all_float {
        return Series::with_data(name, SeriesData::Float(floats));
    }

    // 3. Try bool
    let mut bools = Vec::with_capacity(raw.len());
    let mut all_bool = true;
    for &cell in raw {
        let trimmed = cell.trim();
        if trimmed.eq_ignore_ascii_case("true") {
            bools.push(true);
        } else if trimmed.eq_ignore_ascii_case("false") {
            bools.push(false);
        } else {
            all_bool = false;
            break;
        }
    }
    if all_bool {
        return Series::with_data(name, SeriesData::Bool(bools));
    }

    // 4. Fallback to str
    Series::with_data(
        name,
        SeriesData::Str(raw.iter().map(|&s| s.to_owned()).collect()),
    )
}

fn infer_series_from_json(name: &str, vals: &[Option<&JsonValue>]) -> Series {
    if vals.is_empty() {
        return Series::from_strs(name, &[]);
    }

    // 1. All Int fitting in i32
    let mut ints = Vec::with_capacity(vals.len());
    let mut all_int = true;
    for opt in vals {
        match opt {
            Some(JsonValue::Int(n)) => match i32::try_from(*n) {
                Ok(v) => ints.push(v),
                Err(_) => {
                    all_int = false;
                    break;
                }
            },
            _ => {
                all_int = false;
                break;
            }
        }
    }
    if all_int {
        return Series::with_data(name, SeriesData::Int(ints));
    }

    // 2. All numeric (Int or Float)
    let mut floats = Vec::with_capacity(vals.len());
    let mut all_num = true;
    for opt in vals {
        match opt {
            Some(JsonValue::Float(f)) => floats.push(*f),
            Some(JsonValue::Int(n)) => floats.push(*n as f64),
            _ => {
                all_num = false;
                break;
            }
        }
    }
    if all_num {
        return Series::with_data(name, SeriesData::Float(floats));
    }

    // 3. All Bool
    let mut bools = Vec::with_capacity(vals.len());
    let mut all_bool = true;
    for opt in vals {
        match opt {
            Some(JsonValue::Bool(b)) => bools.push(*b),
            _ => {
                all_bool = false;
                break;
            }
        }
    }
    if all_bool {
        return Series::with_data(name, SeriesData::Bool(bools));
    }

    // 4. Fallback to Str
    let strs = vals
        .iter()
        .map(|opt| match opt {
            None | Some(JsonValue::Null) => String::new(),
            Some(JsonValue::Str(s)) => s.clone(),
            Some(other) => other.to_compact_string(),
        })
        .collect();
    Series::with_data(name, SeriesData::Str(strs))
}

fn build_key_index(series: &Series) -> HashMap<String, Vec<usize>> {
    let mut map: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..series.len_usize() {
        map.entry(series.format_cell(i)).or_default().push(i);
    }
    map
}

fn format_f64(v: &f64) -> String {
    v.to_string()
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_type_inference_and_roundtrip() {
        let csv = "name,age,score,active\nAlice,30,95.5,true\nBob,25,88.0,false\n";
        let df = DataFrame::from_csv(csv).expect("parse csv");
        assert_eq!(df.nrows(), 2);
        assert_eq!(df.ncols(), 4);
        assert_eq!(df.columns(), vec!["name", "age", "score", "active"]);

        assert_eq!(df.column("name").unwrap().dtype(), "str");
        assert_eq!(df.column("age").unwrap().dtype(), "int");
        assert_eq!(df.column("score").unwrap().dtype(), "f64");
        assert_eq!(df.column("active").unwrap().dtype(), "bool");

        assert_eq!(df.column("age").unwrap().get_int(0), Some(30));
        assert_eq!(df.column("score").unwrap().get_f64(1), Some(88.0));
        assert_eq!(df.column("active").unwrap().get_bool(0), Some(true));
        assert_eq!(df.column("name").unwrap().get_str(1).as_deref(), Some("Bob"));

        let out_csv = df.to_csv();
        let df2 = DataFrame::from_csv(&out_csv).expect("reparse csv");
        assert_eq!(df, df2);
    }

    #[test]
    fn json_roundtrip_preserves_types_and_values() {
        let df = DataFrame::from_series(&[
            Series::from_strs("city", &["Paris".into(), "Lyon".into()]),
            Series::from_ints("pop", &[2100, 520]),
            Series::from_floats("temp", &[18.5, 21.0]),
            Series::from_bools("capital", &[true, false]),
        ])
        .unwrap();

        let json = df.to_json();
        let df2 = DataFrame::from_json(&json).expect("parse json");
        assert_eq!(df2.nrows(), 2);
        assert_eq!(df2.column("city").unwrap().to_str_list(), vec!["Paris", "Lyon"]);
        assert_eq!(df2.column("pop").unwrap().to_i32_list(), vec![2100, 520]);
        assert_eq!(df2.column("temp").unwrap().to_f64_list(), vec![18.5, 21.0]);
        assert_eq!(df2.column("capital").unwrap().get_bool(0), Some(true));
    }

    #[test]
    fn closure_and_vectorized_filters_and_sort() {
        let csv = "dept,name,salary\neng,Alice,120.0\nsales,Bob,80.0\neng,Cara,150.0\nsales,Dan,95.0\n";
        let df = DataFrame::from_csv(csv).unwrap();

        let filtered = df.filter(|row| row.f64_or("salary", 0.0) >= 100.0);
        assert_eq!(filtered.nrows(), 2);
        assert_eq!(
            filtered.column("name").unwrap().to_str_list(),
            vec!["Alice", "Cara"]
        );

        let fast_gt = df.filter_gt_f64("salary", 90.0);
        assert_eq!(fast_gt.nrows(), 3);

        let fast_eq = df.filter_eq_str("dept", "eng");
        assert_eq!(fast_eq.nrows(), 2);

        let sorted = df.sort_by("salary", false);
        assert_eq!(
            sorted.column("name").unwrap().to_str_list(),
            vec!["Cara", "Alice", "Dan", "Bob"]
        );
        assert_eq!(sorted.head(2).nrows(), 2);
        assert_eq!(sorted.tail(1).column("name").unwrap().get_str(0).as_deref(), Some("Bob"));
    }

    #[test]
    fn groupby_aggregations() {
        let csv = "dept,salary\neng,100.0\nsales,50.0\neng,200.0\nsales,70.0\neng,150.0\n";
        let df = DataFrame::from_csv(csv).unwrap();
        let gb = df.group_by("dept");

        let counts = gb.count();
        assert_eq!(counts.column("dept").unwrap().to_str_list(), vec!["eng", "sales"]);
        assert_eq!(counts.column("count").unwrap().to_i32_list(), vec![3, 2]);

        let sums = gb.sum("salary");
        assert_eq!(sums.column("salary").unwrap().to_f64_list(), vec![450.0, 120.0]);

        let means = gb.mean("salary");
        assert_eq!(means.column("salary").unwrap().to_f64_list(), vec![150.0, 60.0]);

        let mins = gb.min("salary");
        assert_eq!(mins.column("salary").unwrap().to_f64_list(), vec![100.0, 50.0]);

        let maxs = gb.max("salary");
        assert_eq!(maxs.column("salary").unwrap().to_f64_list(), vec![200.0, 70.0]);
    }

    #[test]
    fn inner_and_left_joins() {
        let users = DataFrame::from_csv("id,name\n1,Alice\n2,Bob\n3,Cara\n").unwrap();
        let orders = DataFrame::from_csv("id,amount\n1,50.0\n1,25.0\n3,99.0\n").unwrap();

        let inner = users.inner_join(&orders, "id");
        assert_eq!(inner.nrows(), 3);
        assert_eq!(
            inner.column("name").unwrap().to_str_list(),
            vec!["Alice", "Alice", "Cara"]
        );
        assert_eq!(
            inner.column("amount").unwrap().to_f64_list(),
            vec![50.0, 25.0, 99.0]
        );

        let left = users.left_join(&orders, "id");
        assert_eq!(left.nrows(), 4);
        assert_eq!(
            left.column("name").unwrap().to_str_list(),
            vec!["Alice", "Alice", "Bob", "Cara"]
        );
        assert_eq!(
            left.column("amount").unwrap().to_f64_list(),
            vec![50.0, 25.0, 0.0, 99.0]
        );
    }

    #[test]
    fn series_operators_and_reductions() {
        let a = Series::from_ints("a", &[2, 4, 6]);
        let b = Series::from_ints("b", &[1, 2, 3]);

        assert_eq!(series_add(&a, &b).to_i32_list(), vec![3, 6, 9]);
        assert_eq!(series_sub(&a, &b).to_i32_list(), vec![1, 2, 3]);
        assert_eq!(series_mul(&a, &b).to_i32_list(), vec![2, 8, 18]);
        assert_eq!(series_div(&a, &b).to_f64_list(), vec![2.0, 2.0, 2.0]);

        assert_eq!(series_add_scalar(&a, 1.5).to_f64_list(), vec![3.5, 5.5, 7.5]);
        assert_eq!(series_sub_scalar(&a, 1.0).to_f64_list(), vec![1.0, 3.0, 5.0]);
        assert_eq!(series_mul_scalar(&a, 0.5).to_f64_list(), vec![1.0, 2.0, 3.0]);
        assert_eq!(series_div_scalar(&a, 2.0).to_f64_list(), vec![1.0, 2.0, 3.0]);

        assert_eq!(scalar_add_series(10.0, &a).to_f64_list(), vec![12.0, 14.0, 16.0]);
        assert_eq!(scalar_sub_series(10.0, &a).to_f64_list(), vec![8.0, 6.0, 4.0]);
        assert_eq!(scalar_mul_series(3.0, &a).to_f64_list(), vec![6.0, 12.0, 18.0]);
        assert_eq!(scalar_div_series(12.0, &a).to_f64_list(), vec![6.0, 3.0, 2.0]);
        assert_eq!(series_neg(&a).to_i32_list(), vec![-2, -4, -6]);

        assert_eq!(a.sum(), 12.0);
        assert_eq!(a.mean(), 4.0);
        assert_eq!(a.min(), 2.0);
        assert_eq!(a.max(), 6.0);
        assert_eq!(
            Series::from_strs("k", &["b".into(), "a".into(), "b".into()]).unique_strs(),
            vec!["b", "a"]
        );
    }

    #[test]
    fn column_transforms_describe_and_pretty() {
        let df = DataFrame::from_csv("x,y\n1,10.0\n2,20.0\n1,30.0\n").unwrap();
        let doubled = series_mul_scalar(&df.column("y").unwrap(), 2.0).rename("y2");
        let df2 = df.with_column(&doubled).rename("x", "id").drop("y");
        assert_eq!(df2.columns(), vec!["id", "y2"]);
        assert_eq!(df2.unique("id").nrows(), 2);

        let desc = df.describe();
        assert_eq!(desc.nrows(), 2);
        assert_eq!(desc.column("column").unwrap().to_str_list(), vec!["x", "y"]);

        let table = df.pretty();
        assert!(table.contains("x (int)"));
        assert!(table.contains("y (f64)"));
    }

    #[test]
    fn series_to_ndarray_preserves_shape_and_values() {
        let s_int = Series::from_ints("id", &[1, 2, 3]);
        let arr_int = s_int.to_ndarray();
        assert_eq!(arr_int.shape(), vec![3]);
        assert_eq!(arr_int.to_list(), vec![1.0, 2.0, 3.0]);

        let s_flt = Series::from_floats("w", &[1.5, 2.5]);
        let arr_flt = s_flt.to_ndarray();
        assert_eq!(arr_flt.shape(), vec![2]);
        assert_eq!(arr_flt.sum(), 4.0);

        let s_empty = Series::from_floats("empty", &[]);
        assert_eq!(s_empty.to_ndarray().shape(), vec![0]);
    }
}
