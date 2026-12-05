// Runs patches on @sanity/mutator and prints each result, for checking a
// case by hand (`_id` and `id` are added):
//
//   node --import ./oracle/hooks.mjs oracle/try.mjs '[[<doc>, <patch>], ...]'
import {mutator} from './hooks.mjs'

const {Patcher} = await mutator('src/patch/index.ts')
for (const [doc, patch] of JSON.parse(process.argv[2])) {
  try {
    console.log(JSON.stringify(new Patcher({id: 'a', ...patch}).apply({_id: 'a', ...doc})))
  } catch (e) {
    console.log('error:', e.message)
  }
}
