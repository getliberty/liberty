//! Namespaced library functions (M1b Task 3) through the public API:
//! `string::`, `array::`, `math::`, `pt::`, `sanity::`, `releases::`, `text::query`. Written
//! from groq-js 03efc92 (`src/evaluator/functions/*.ts`) and spec §14; every
//! type mismatch that groq-js turns into null is covered.

mod array;
mod math;
mod pt;
mod sanity;
mod string;
mod text;
