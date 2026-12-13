import { describe, expect, it } from "vitest"

import { upstream, group } from "@/test/fixtures"
import { offeredModels, offeredModelStates } from "./group-models"

const a = upstream({ id: 1, models: [{ model: "gpt" }, { model: "o3" }] })
const b = upstream({ id: 2, models: [{ model: "o3" }, { model: "claude" }] })
const member = (id: number) => ({ id, priority: 0, weight: 2 })

describe("offeredModels", () => {
  it("leaves out a model only when every group serving it withholds it", () => {
    const x = group({ id: 1, upstreams: [member(1)], disabled_models: ["o3"] })
    const y = group({ id: 2, upstreams: [member(2)] })
    expect(offeredModels([x], [a, b]).sort()).toEqual(["gpt"])
    // `y` still gives o3.
    expect(offeredModels([x, y], [a, b]).sort()).toEqual([
      "claude",
      "gpt",
      "o3",
    ])
  })
})

describe("offeredModelStates", () => {
  const ok = upstream({
    id: 3,
    models: [{ model: "o3" }],
    model_health: [
      {
        model: "o3",
        requests: 1,
        failed: 0,
        last_ok: true,
        last_at: 0,
        last_status: 200,
      },
    ],
  })
  const off = upstream({ id: 4, enabled: false, models: [{ model: "o3" }] })

  it("takes the best state among the upstreams serving a model", () => {
    const g = group({ upstreams: [member(3), member(4), member(1)] })
    const s = offeredModelStates([g], [a, ok, off], 0)
    expect(s.get("o3")?.state).toBe("ok")
    expect(s.get("gpt")?.state).toBe("untried")
  })

  it("leaves out the upstreams of a group that withholds the model", () => {
    const x = group({ id: 1, upstreams: [member(3)], disabled_models: ["o3"] })
    const y = group({ id: 2, upstreams: [member(4)] })
    const s = offeredModelStates([x, y], [ok, off], 0)
    expect(s.get("o3")?.state).toBe("down")
    expect([...offeredModelStates([x], [ok, off], 0).keys()]).toEqual([])
  })
})
