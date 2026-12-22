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

private theorem chunksFrom_spec_check (curRev text : List Char)
    (accRev : List (List Char)) (slack : Nat) :
    let cap := max 1 ((model.slots curRev.reverse).length + slack)
    let seen := (model.slots curRev.reverse).reverse
    let fresh := model.chunksFrom cap curRev seen [] text
    let chunks := model.chunksFrom cap curRev seen accRev text
    (chunks == accRev.reverse ++ fresh) &&
      fresh.all (fun part => !part.isEmpty && (model.slots part).length ≤ cap) &&
      model.chained cap fresh && curRev.reverse.isPrefixOf (fresh.head?.getD []) := by
  dsimp
  have hacc := model.chunksFrom_acc (max 1 ((model.slots curRev.reverse).length + slack))
    curRev (model.slots curRev.reverse).reverse accRev text
  have spec := model.chunksFrom_spec (max 1 ((model.slots curRev.reverse).length + slack))
    (by omega) text curRev (model.slots curRev.reverse).reverse rfl (by simp; omega)
  rw [hacc, beq_self_eq_true, Bool.true_and, spec.2.1, Bool.and_true]
  refine Bool.and_eq_true_iff.mpr ⟨?_, ?_⟩
  · simp only [List.all_eq_true, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff,
      decide_eq_true_eq]
    exact spec.1
  · by_cases empty : curRev = []
    · simp [empty]
    · obtain ⟨tail, rest, split_eq⟩ := spec.2.2 empty
      rw [split_eq]
      exact List.isPrefixOf_iff_prefix.mpr ⟨tail, rfl⟩

#assay model.split model.chunksFrom using
  model.chunksFrom_acc model.flatten_chunksFrom model.flatten_split
  model.split_fits model.split_chained chunksFrom_spec_check

#assay model.slots model.slotsFrom model.evdevKey model.position model.positionFrom using
  model.mem_slotsFrom model.evdevKey_isSome model.evdevKey_slot model.positionFrom_add
  model.slots_nodup model.slots_snoc model.split_fits model.split_chained
