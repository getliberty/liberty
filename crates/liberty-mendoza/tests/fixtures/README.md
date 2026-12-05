# Mendoza conformance fixtures

Vendored from, or generated with, the upstream Mendoza implementations by
Sanity.io (MIT licensed; notices below).

- `go-patches.json`: document pairs with the patches the Go reference emits
  (`mendoza.CreateDoublePatch`, `patch` = left to right, `reverse` = right to
  left). The first 22 pairs are the `Documents` of `roundtrip_test.go` in
  [sanity-io/mendoza](https://github.com/sanity-io/mendoza) at `530f2f5`;
  the rest are Liberty inputs (Sanity-like documents) run through the same
  Go encoder.
- `mendoza-js-apply.jsonl`: every distinct `applyPatch(left, patch)` call made
  by the test suite of [sanity-io/mendoza-js](https://github.com/sanity-io/mendoza-js)
  at `b20f5b9` (`test/simple-patcher.test.ts`, `test/incremental-patcher.test.ts`),
  recorded with the result (`right`) or the thrown message (`error`) that
  mendoza-js produced. This is the decoder Studio runs.

## sanity-io/mendoza

MIT License

Copyright (c) 2020-2021 Sanity.io

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## sanity-io/mendoza-js

MIT License

Copyright (c) 2024 Sanity.io

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
