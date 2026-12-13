import { expect, it } from "vitest"

import { splitKeys } from "./split-keys"

// The same case as `pasted_keys_keep_json_whole` in
// crates/providers/src/upstream/credential.rs: both sides must agree.
it("splits plain keys and keeps JSON objects whole", () => {
  const text =
    'sk-a sk-b,sk-c\n{\n  "type": "service_account",\n  "k": "a } b"\n}\n{"x":{"y":1}} sk-d'
  expect(splitKeys(text)).toEqual([
    "sk-a",
    "sk-b",
    "sk-c",
    '{\n  "type": "service_account",\n  "k": "a } b"\n}',
    '{"x":{"y":1}}',
    "sk-d",
  ])
})

it("ignores blank input", () => {
  expect(splitKeys("  \n ,, ")).toEqual([])
})
