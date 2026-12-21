import Leanassay
import LeanRustGen.Embed.sellaite.h4d757ff9c4eb4e65.model

open Plausible

private def keymapChar : Gen Char :=
  Gen.elements " abcd+09".toList (by decide)

local instance : Arbitrary Char where
  arbitrary := keymapChar

local instance : Arbitrary (List Char) where
  arbitrary := Gen.oneOf #[pure [], List.singleton <$> keymapChar, Gen.listOf keymapChar]

local instance : Arbitrary Nat where
  arbitrary := (·.val) <$> Gen.choose Nat 0 5 (by decide)

private theorem chunksFrom_spec_check (cur text : List Char) (slack : Nat) :
    let cap := max 1 ((model.slots cur).length + slack)
    let chunks := model.chunksFrom cap cur (model.slots cur) text
    chunks.all (fun part => !part.isEmpty && (model.slots part).length ≤ cap) &&
      model.chained cap chunks && cur.isPrefixOf (chunks.head?.getD []) := by
  dsimp
  have spec := model.chunksFrom_spec (max 1 ((model.slots cur).length + slack))
    (by omega) text cur (model.slots cur) rfl (by omega)
  rw [spec.2.1, Bool.and_true]
  refine Bool.and_eq_true_iff.mpr ⟨?_, ?_⟩
  · simp only [List.all_eq_true, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff,
      decide_eq_true_eq]
    exact spec.1
  · by_cases empty : cur = []
    · simp [empty]
    · obtain ⟨tail, rest, split_eq⟩ := spec.2.2 empty
      rw [split_eq]
      exact List.isPrefixOf_iff_prefix.mpr ⟨tail, rfl⟩

#assay model.split model.chunksFrom using
  model.flatten_chunksFrom model.flatten_split model.split_fits model.split_chained
  chunksFrom_spec_check

#assay model.slots model.evdevKey using
  model.evdevKey_isSome model.evdevKey_slot model.slots_nodup model.slots_snoc
  model.split_fits model.split_chained
