import Leanassay
import LeanRustGen.Embed.sellaite.h4c91cc6c16448b8b.model

open Plausible

private def flag : Gen Bool := Gen.elements [false, true] (by decide)

local instance : Arbitrary model.State where
  arbitrary := do
    let pause ← Gen.elements [model.Pause.running, .paused, .resuming] (by decide)
    return ⟨pause, ← flag, ← flag, ← flag, ← flag⟩

local instance : Shrinkable model.State where
  shrink _ := []

local instance : Arbitrary model.Event where
  arbitrary := Gen.elements [model.Event.stop, .resume, .takeOver, .giveBack, .orphaned,
    .userActive, .userIdle, .agentActive, .agentIdle] (by decide)

local instance : Shrinkable model.Event where
  shrink _ := []

#assay model.step model.settle model.idle model.blocked
