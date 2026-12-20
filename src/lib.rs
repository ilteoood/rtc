#![deny(clippy::all)]
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use napi::bindgen_prelude::{Array, Env, FnArgs, FunctionRef, JsValue};
use napi::iterator::Generator;
use napi::{sys, Error, JsString, Result, Status};
use crate::structs::{ChunkIterator, ChunkResult, SplitOptions};

mod structs;
mod utils;

#[macro_use]
extern crate napi_derive;

struct ChunkBounds {
  start_index: usize,
  start_offset: u32,
  end_index: usize,
  end_offset: u32,
}

fn find_chunk_bounds<E>(
  line_count: usize,
  start: Option<u32>,
  end: Option<u32>,
  mut line_length: impl FnMut(usize) -> std::result::Result<u32, E>,
) -> std::result::Result<Option<ChunkBounds>, E> {
  if line_count == 0 {
    return Ok(None);
  }

  let start_value = start.unwrap_or(0);
  let mut current_length = 0u32;
  let mut start_index = None;
  let mut start_offset = 0;
  let mut end_index = None;
  let mut end_offset = 0;
  let mut last_line_length = 0;

  for index in 0..line_count {
    let row_length = line_length(index)?;
    last_line_length = row_length;
    current_length += row_length;

    if current_length >= start_value && start_index.is_none() {
      start_index = Some(index);
      start_offset = row_length - (current_length - start_value);
    }

    if let Some(end_value) = end {
      if current_length > end_value {
        end_index = Some(index);
        end_offset = row_length - (current_length - end_value);
        break;
      }
    } else if start_index.is_some() {
      end_index = Some(line_count - 1);
      end_offset = if index == line_count - 1 {
        row_length
      } else {
        line_length(line_count - 1)?
      };
      break;
    }
  }

  let Some(start_index) = start_index else {
    return Ok(None);
  };

  let (end_index, end_offset) = match end_index {
    Some(end_index) => (end_index, end_offset),
    None => (line_count - 1, last_line_length),
  };

  Ok(Some(ChunkBounds {
    start_index,
    start_offset,
    end_index,
    end_offset,
  }))
}

fn slice_line(
  env: &Env,
  line: JsString,
  line_length: u32,
  from: u32,
  to: u32,
) -> Result<sys::napi_value> {
  if from == 0 && to == line_length {
    return Ok(line.raw());
  }
  if from >= to {
    return Ok(env.create_string("")?.raw());
  }

  let utf16 = line.into_utf16()?;
  let units = &utf16.as_slice()[..line_length as usize];
  Ok(env.create_string_utf16(&units[from as usize..to as usize])?.raw())
}

fn call_array_slice(
  env: &Env,
  array: Array,
  start: u32,
  end: u32,
) -> Result<sys::napi_value> {
  let mut slice_function = std::ptr::null_mut();
  napi::check_status!(
    unsafe {
      sys::napi_get_named_property(
        env.raw(),
        array.raw(),
        c"slice".as_ptr(),
        &mut slice_function,
      )
    },
    "Failed to get Array.slice"
  )?;

  let mut start_value = std::ptr::null_mut();
  let mut end_value = std::ptr::null_mut();
  napi::check_status!(unsafe { sys::napi_create_uint32(env.raw(), start, &mut start_value) })?;
  napi::check_status!(unsafe { sys::napi_create_uint32(env.raw(), end, &mut end_value) })?;
  let arguments = [start_value, end_value];
  let mut result = std::ptr::null_mut();
  napi::check_status!(
    unsafe {
      sys::napi_call_function(
        env.raw(),
        array.raw(),
        slice_function,
        arguments.len(),
        arguments.as_ptr(),
        &mut result,
      )
    },
    "Failed to call Array.slice"
  )?;
  Ok(result)
}

fn set_array_element(
  env: &Env,
  array: sys::napi_value,
  index: u32,
  value: sys::napi_value,
) -> Result<()> {
  napi::check_status!(
    unsafe { sys::napi_set_element(env.raw(), array, index, value) },
    "Failed to set array element"
  )
}

type BoundsHelper = FunctionRef<FnArgs<(sys::napi_value, u32, Option<u32>)>, Option<Vec<u32>>>;

const BOUNDS_HELPER_THRESHOLD: usize = 32;

const BOUNDS_HELPER_SCRIPT: &str = r#"(input, start, end) => {
  if (input.length === 0) return null;
  let currentLength = 0;
  let startIndex = -1;
  let startOffset = 0;
  let endIndex = -1;
  let endOffset = 0;
  let lastLineLength = 0;
  for (let index = 0; index < input.length; index++) {
    const rowLength = input[index].length;
    lastLineLength = rowLength;
    currentLength += rowLength;
    if (startIndex < 0 && currentLength >= start) {
      startIndex = index;
      startOffset = rowLength - (currentLength - start);
    }
    if (end !== null) {
      if (currentLength > end) {
        endIndex = index;
        endOffset = rowLength - (currentLength - end);
        break;
      }
    } else if (startIndex >= 0) {
      endIndex = input.length - 1;
      endOffset = index === endIndex ? rowLength : input[endIndex].length;
      break;
    }
  }
  if (startIndex < 0) return null;
  if (end !== null && endIndex < 0) {
    endIndex = input.length - 1;
    endOffset = lastLineLength;
  }
  return [startIndex, startOffset, endIndex, endOffset];
}"#;

static BOUNDS_HELPERS: OnceLock<Mutex<HashMap<usize, Arc<BoundsHelper>>>> = OnceLock::new();

fn bounds_helper(env: &Env) -> Result<Arc<BoundsHelper>> {
  let env_key = env.raw() as usize;
  let helpers = BOUNDS_HELPERS.get_or_init(|| Mutex::new(HashMap::new()));
  {
    let cached = helpers.lock().map_err(|_| {
      Error::new(
        Status::GenericFailure,
        "Bounds helper cache lock poisoned".to_owned(),
      )
    })?;
    if let Some(helper) = cached.get(&env_key) {
      return Ok(Arc::clone(helper));
    }
  }

  let helper = Arc::new(env.run_script::<_, BoundsHelper>(BOUNDS_HELPER_SCRIPT)?);
  let mut cached = helpers.lock().map_err(|_| {
    Error::new(
      Status::GenericFailure,
      "Bounds helper cache lock poisoned".to_owned(),
    )
  })?;
  if let Some(existing) = cached.get(&env_key) {
    return Ok(Arc::clone(existing));
  }
  env.add_env_cleanup_hook(env_key, |env_key| {
    if let Some(helpers) = BOUNDS_HELPERS.get() {
      if let Ok(mut helpers) = helpers.lock() {
        helpers.remove(&env_key);
      }
    }
  })?;
  cached.insert(env_key, Arc::clone(&helper));
  Ok(helper)
}

fn find_chunk_bounds_with_helper(
  env: &Env,
  text: Array,
  start: Option<u32>,
  end: Option<u32>,
) -> Result<Option<ChunkBounds>> {
  let helper = bounds_helper(env)?;
  let values: Option<Vec<u32>> =
    helper
      .borrow_back(env)?
      .call(FnArgs::from((text.raw(), start.unwrap_or(0), end)))?;
  let Some(values) = values else {
    return Ok(None);
  };
  let [start_index, start_offset, end_index, end_offset] = values.as_slice() else {
    return Err(Error::new(
      Status::GenericFailure,
      "Invalid chunk bounds from helper".to_owned(),
    ));
  };

  Ok(Some(ChunkBounds {
    start_index: *start_index as usize,
    start_offset: *start_offset,
    end_index: *end_index as usize,
    end_offset: *end_offset,
  }))
}

#[napi(ts_return_type = "Array<string>")]
pub fn get_chunk<'env>(
  env: Env,
  #[napi(ts_arg_type = "Array<string>")] text: Array<'env>,
  start: Option<u32>,
  end: Option<u32>,
) -> Result<sys::napi_value> {
  if start.unwrap_or(0) == 0 && end.is_none() {
    return Ok(text.raw());
  }

  let line_count = text.len() as usize;
  let bounds = if line_count > BOUNDS_HELPER_THRESHOLD {
    find_chunk_bounds_with_helper(&env, text, start, end)?
  } else {
    find_chunk_bounds(line_count, start, end, |index| {
      let line = text
        .get::<JsString>(index as u32)?
        .ok_or_else(|| Error::new(Status::InvalidArg, "Array index out of bounds".to_owned()))?;
      line.utf16_len().map(|length| length as u32)
    })?
  };

  let Some(bounds) = bounds else {
    return Ok(Array::from_vec(&env, Vec::<sys::napi_value>::new())?.raw());
  };

  let start_line = text
    .get::<JsString>(bounds.start_index as u32)?
    .ok_or_else(|| Error::new(Status::InvalidArg, "Array index out of bounds".to_owned()))?;
  let start_length = start_line.utf16_len()? as u32;

  if bounds.start_index == bounds.end_index {
    let value = slice_line(
      &env,
      start_line,
      start_length,
      bounds.start_offset,
      bounds.end_offset,
    )?;
    return Ok(Array::from_vec(&env, vec![value])?.raw());
  }

  let end_line = text
    .get::<JsString>(bounds.end_index as u32)?
    .ok_or_else(|| Error::new(Status::InvalidArg, "Array index out of bounds".to_owned()))?;
  let end_length = end_line.utf16_len()? as u32;

  let include_start = bounds.start_offset < start_length;
  let include_end = bounds.end_offset > 0;
  let first_index = if include_start {
    bounds.start_index
  } else {
    bounds.start_index + 1
  };
  let last_index = if include_end {
    bounds.end_index
  } else {
    bounds.end_index - 1
  };

  if first_index > last_index {
    return Ok(Array::from_vec(&env, Vec::<sys::napi_value>::new())?.raw());
  }

  let result = call_array_slice(&env, text, first_index as u32, (last_index + 1) as u32)?;

  if include_start && bounds.start_offset > 0 {
    let value = slice_line(
      &env,
      start_line,
      start_length,
      bounds.start_offset,
      start_length,
    )?;
    set_array_element(&env, result, 0, value)?;
  }

  if include_end && bounds.end_offset < end_length {
    let value = slice_line(&env, end_line, end_length, 0, bounds.end_offset)?;
    set_array_element(&env, result, (last_index - first_index) as u32, value)?;
  }

  Ok(result)
}

#[napi]
pub fn iterate_chunks(text: Vec<String>, split_options: Option<SplitOptions>) -> ChunkIterator {
  ChunkIterator::new(text, split_options)
}

#[napi]
pub fn split(text: Vec<String>, split_options: Option<SplitOptions>) -> Vec<ChunkResult> {
  let mut chunk_iterator = iterate_chunks(text, split_options);
  let mut chunk_result = Vec::new();

  while let Some(chunk) = chunk_iterator.next(None) {
    chunk_result.push(chunk);
  }

  chunk_result
}

#[cfg(test)]
fn get_chunk_strings(text: &[String], start: Option<u32>, end: Option<u32>) -> Vec<String> {
  let bounds = find_chunk_bounds(text.len(), start, end, |index| {
    std::result::Result::<u32, ()>::Ok(text[index].encode_utf16().count() as u32)
  })
  .expect("infallible length lookup");

  let Some(bounds) = bounds else {
    return vec![];
  };

  let slice = |line: &String, from: u32, to: u32| -> String {
    if from >= to {
      return String::new();
    }
    let units: Vec<u16> = line.encode_utf16().collect();
    String::from_utf16(&units[from as usize..to as usize]).expect("valid utf16 slice")
  };
  let length = |line: &String| line.encode_utf16().count() as u32;

  if bounds.start_index == bounds.end_index {
    return vec![slice(
      &text[bounds.start_index],
      bounds.start_offset,
      bounds.end_offset,
    )];
  }

  let mut result = vec![slice(
    &text[bounds.start_index],
    bounds.start_offset,
    length(&text[bounds.start_index]),
  )];
  result.extend_from_slice(&text[bounds.start_index + 1..bounds.end_index]);
  result.push(slice(&text[bounds.end_index], 0, bounds.end_offset));
  result.into_iter().filter(|value| !value.is_empty()).collect()
}

#[cfg(test)]
mod tests_get_chunk {
  use super::*;

  #[test]
  fn test_should_return_the_full_string_if_no_start_end_provided() {
    assert_eq!(
      get_chunk_strings(&[String::from("abcdefgh")], Option::None, Option::None),
      vec![String::from("abcdefgh")]
    );
    assert_eq!(
      get_chunk_strings(
        &[
          String::from("abc"),
          String::from("def"),
          String::from("gh")
        ],
        Option::None,
        Option::None
      ),
      vec![
        String::from("abc"),
        String::from("def"),
        String::from("gh")
      ]
    )
  }

  #[test]
  fn test_should_return_substring_for_start_only() {
    assert_eq!(
      get_chunk_strings(&[String::from("abcdefgh")], Some(2), Option::None),
      vec![String::from("cdefgh")]
    );
    assert_eq!(
      get_chunk_strings(
        &[
          String::from("abc"),
          String::from("def"),
          String::from("gh")
        ],
        Some(3),
        Option::None
      ),
      vec![String::from("def"), String::from("gh")]
    );
  }
}
