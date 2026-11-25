// Turns the server's OpenAPI document into a typed client: `just api` runs it after the server writes
// `src/generated/openapi.json`. Pass `<input> <output>` to generate elsewhere (used by `just api-check`).
import { createClient } from '@hey-api/openapi-ts'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

const root = resolve(import.meta.dir, '..')
const [input = join(root, 'src/generated/openapi.json'), output = join(root, 'src/generated')] = Bun.argv.slice(2)

// The generator empties its output folder, which holds the input, so read the document first.
const source = await Bun.file(input).text()
const temporary = await mkdtemp(join(tmpdir(), 'tuttofare-api-'))
const temporaryInput = join(temporary, 'openapi.json')
await Bun.write(temporaryInput, source)
try {
  await createClient({
    input: temporaryInput,
    output: { path: output, clean: true, entryFile: false },
    plugins: ['@hey-api/client-fetch', '@hey-api/typescript', '@hey-api/sdk', '@tanstack/react-query'],
    logs: { level: 'silent', file: false },
  })
} finally {
  await rm(temporary, { recursive: true, force: true })
}
await Bun.write(join(output, 'openapi.json'), source)
