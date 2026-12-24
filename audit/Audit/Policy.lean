import Leanassay
import LeanRustGen.Embed.sellaite.h016defdf85b98ea9.model

open Plausible

private def flag : Gen Bool := Gen.elements [false, true] (by decide)

local instance : Arbitrary model.Intent where
  arbitrary := Gen.elements [model.Intent.ordinary, .send, .submit, .purchase, .password,
    .navigate] (by decide)

local instance : Shrinkable model.Intent where
  shrink _ := []

local instance : Arbitrary model.Action where
  arbitrary := return ⟨← flag, ← flag, ← flag⟩

local instance : Shrinkable model.Action where
  shrink _ := []

local instance : Arbitrary model.Element where
  arbitrary := return ⟨← flag, ← flag, ← flag⟩

local instance : Shrinkable model.Element where
  shrink _ := []

local instance : Arbitrary model.OnFailure where
  arbitrary := Gen.elements [model.OnFailure.allow, .approve, .error] (by decide)

local instance : Shrinkable model.OnFailure where
  shrink _ := []

local instance : Arbitrary model.Probe where
  arbitrary := do
    if ← flag then return .failed else return .found (← Arbitrary.arbitrary)

local instance : Shrinkable model.Probe where
  shrink _ := []

local instance : Arbitrary model.Reason where
  arbitrary := Gen.elements [model.Reason.send, .submit, .purchase, .password, .navigation,
    .passwordField, .sensitiveButton, .submitShortcut, .unverified] (by decide)

local instance : Shrinkable model.Reason where
  shrink _ := []

#assay model.decidePolicy model.declared model.detected
