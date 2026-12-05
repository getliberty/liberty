// Benchmarks mendoza-js `applyPatch` on the exported workloads (mendoza-js
// has no encoder). Prints the median time per call in microseconds.
//
//   node bench.mjs <workloads-dir>
import {readdirSync, readFileSync} from 'node:fs'
import {join} from 'node:path'
import {applyPatch} from 'mendoza'

const dir = process.argv[2]
if (!dir) throw new Error('usage: node bench.mjs <workloads-dir>')

function median(values) {
  const sorted = [...values].sort((a, b) => a - b)
  return sorted[Math.floor(sorted.length / 2)]
}

for (const file of readdirSync(dir).filter((f) => f.endsWith('.json')).sort()) {
  const {left, patch} = JSON.parse(readFileSync(join(dir, file), 'utf8'))
  // Warm up, then time batches for about two seconds.
  for (let i = 0; i < 200; i++) applyPatch(left, patch)
  const samples = []
  const deadline = performance.now() + 2000
  while (performance.now() < deadline) {
    const batch = 50
    const start = performance.now()
    for (let i = 0; i < batch; i++) applyPatch(left, patch)
    samples.push(((performance.now() - start) * 1000) / batch)
  }
  console.log(`apply_patch/${file.replace('.json', '')}: ${median(samples).toFixed(2)} µs`)
}
