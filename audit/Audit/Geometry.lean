import Leanassay
import LeanRustGen.Embed.sellaite.h434e341aaed83712.model

open Plausible

local instance : Arbitrary Nat where
  arbitrary := (fun n => n.val) <$> Gen.choose Nat 0 6 (by decide)

local instance : Arbitrary Int where
  arbitrary := (fun n => (n.val : Int) - 4) <$> Gen.choose Nat 0 12 (by decide)

local instance : Arbitrary model.Rect where
  arbitrary := do
    let coordinate : Gen Nat := Arbitrary.arbitrary
    return ⟨← coordinate, ← coordinate, ← coordinate, ← coordinate⟩

local instance : Shrinkable model.Rect where
  shrink _ := []

#assay model.inside model.fits
#assay model.clip model.around model.between
