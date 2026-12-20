#![deny(clippy::all)]
use crate::structs::{ChunkIterator, ChunkResult, SplitOptions};
use napi::bindgen_prelude::{Array, Env};
use napi::iterator::Generator;
use napi::{sys, Error, JsString, JsValue, Result, Status};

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
  let units = utf16
    .as_slice()
    .get(..line_length as usize)
    .ok_or_else(|| {
      Error::new(
        Status::GenericFailure,
        "Line length exceeds string".to_owned(),
      )
    })?;
  let slice = units
    .get(from as usize..to as usize)
    .ok_or_else(|| Error::new(Status::GenericFailure, "Invalid chunk bounds".to_owned()))?;
  Ok(env.create_string_utf16(slice)?.raw())
}

#[napi(ts_return_type = "Array<string>")]
pub fn get_chunk<'env>(
  env: Env,
  #[napi(ts_arg_type = "Array<string>")] text: Array<'env>,
  start: Option<u32>,
  end: Option<u32>,
) -> Result<sys::napi_value> {
  let line_count = text.len() as usize;
  let mut lines = Vec::with_capacity(line_count);
  for index in 0..line_count {
    lines.push(
      text
        .get::<JsString>(index as u32)?
        .ok_or_else(|| Error::new(Status::InvalidArg, "Array index out of bounds".to_owned()))?,
    );
  }

  let bounds = find_chunk_bounds(line_count, start, end, |index| {
    lines[index].utf16_len().map(|length| length as u32)
  })?;

  let Some(bounds) = bounds else {
    return Ok(Array::from_vec(&env, Vec::<sys::napi_value>::new())?.raw());
  };

  let start_length = lines[bounds.start_index].utf16_len()? as u32;

  if bounds.start_index == bounds.end_index {
    let value = slice_line(
      &env,
      lines[bounds.start_index],
      start_length,
      bounds.start_offset,
      bounds.end_offset,
    )?;
    return Ok(Array::from_vec(&env, vec![value])?.raw());
  }

  let end_length = lines[bounds.end_index].utf16_len()? as u32;
  let mut result = Vec::with_capacity(bounds.end_index - bounds.start_index + 1);

  if bounds.start_offset < start_length {
    result.push(slice_line(
      &env,
      lines[bounds.start_index],
      start_length,
      bounds.start_offset,
      start_length,
    )?);
  }

  for line in lines
    .iter()
    .take(bounds.end_index)
    .skip(bounds.start_index + 1)
  {
    if line.utf16_len()? > 0 {
      result.push(line.raw());
    }
  }

  if bounds.end_offset > 0 {
    result.push(slice_line(
      &env,
      lines[bounds.end_index],
      end_length,
      0,
      bounds.end_offset,
    )?);
  }

  Ok(Array::from_vec(&env, result)?.raw())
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
mod tests_find_chunk_bounds {
  use super::*;

  #[test]
  fn finds_bounds_without_start_or_end() {
    let bounds = find_chunk_bounds(3, None, None, |index| Ok::<_, ()>([3u32, 3, 2][index]))
      .unwrap()
      .unwrap();
    assert_eq!(bounds.start_index, 0);
    assert_eq!(bounds.start_offset, 0);
    assert_eq!(bounds.end_index, 2);
    assert_eq!(bounds.end_offset, 2);
  }

  #[test]
  fn finds_offset_for_start_only() {
    let bounds = find_chunk_bounds(3, Some(3), None, |index| Ok::<_, ()>([3u32, 3, 2][index]))
      .unwrap()
      .unwrap();
    assert_eq!((bounds.start_index, bounds.start_offset), (0, 3));
    assert_eq!((bounds.end_index, bounds.end_offset), (2, 2));
  }
}
