import {createRequire} from 'node:module'
import {pathToFileURL} from 'node:url'

const require = createRequire(import.meta.url)
const fromStudio = createRequire(require.resolve('sanity/package.json'))
export const cli = pathToFileURL(fromStudio.resolve('@sanity/cli/package.json'))
