namespace model

inductive Modifier where
  | shift
  | control
  | alt
  | logo
  deriving DecidableEq, Repr

def Modifier.bit : Modifier → Nat
  | .shift => 0
  | .control => 2
  | .alt => 3
  | .logo => 6

def realModifiers : List String :=
  ["Shift", "Lock", "Control", "Mod1", "Mod2", "Mod3", "Mod4", "Mod5"]

def Modifier.xkbName : Modifier → String
  | .shift => "Shift"
  | .control => "Control"
  | .alt => "Mod1"
  | .logo => "Mod4"

def mask : List Modifier → Nat
  | [] => 0
  | m :: ms => 2 ^ m.bit ||| mask ms

def piecesFrom (curRev : List Char) (accRev : List (List Char)) : List Char → List (List Char)
  | [] => (curRev.reverse :: accRev).reverse
  | c :: cs =>
    if c = '+' then piecesFrom [] (curRev.reverse :: accRev) cs
    else piecesFrom (c :: curRev) accRev cs

def pieces (text : List Char) : List (List Char) := piecesFrom [] [] text

def join : List (List Char) → List Char
  | [] => []
  | [p] => p
  | p :: q :: r => p ++ '+' :: join (q :: r)

def chord (text : List Char) : Option (List (List Char) × List Char) :=
  let ps := pieces text
  if ps.any List.isEmpty then none
  else match ps.getLast? with
    | some key => some (ps.dropLast, key)
    | none => none

theorem bit_injective (a b : Modifier) (h : a.bit = b.bit) : a = b := by
  cases a <;> cases b <;> simp_all [Modifier.bit]

theorem bit_xkbName (m : Modifier) : realModifiers[m.bit]? = some m.xkbName := by
  cases m <;> rfl

theorem testBit_mask (ms : List Modifier) (i : Nat) :
    (mask ms).testBit i = ms.any (fun m => decide (m.bit = i)) := by
  induction ms with
  | nil => simp [mask]
  | cons m ms ih => simp [mask, Nat.testBit_or, Nat.testBit_two_pow, ih]

theorem piecesFrom_ne_nil (curRev : List Char) (accRev : List (List Char)) (text : List Char) :
    piecesFrom curRev accRev text ≠ [] := by
  induction text generalizing curRev accRev with
  | nil => simp [piecesFrom]
  | cons c cs ih =>
    unfold piecesFrom
    split <;> exact ih _ _

theorem join_append_pair (xs : List (List Char)) (a b : List Char) :
    join (xs ++ [a, b]) = join (xs ++ [a ++ '+' :: b]) := by
  induction xs with
  | nil => simp [join]
  | cons x xs ih =>
    cases xs with
    | nil => simp [join]
    | cons y ys =>
      simp only [List.cons_append, join]
      simpa using congrArg (fun t => x ++ '+' :: t) ih

theorem join_piecesFrom (curRev : List Char) (accRev : List (List Char)) (text : List Char) :
    join (piecesFrom curRev accRev text) = join (accRev.reverse ++ [curRev.reverse ++ text]) := by
  induction text generalizing curRev accRev with
  | nil => simp [piecesFrom]
  | cons c cs ih =>
    unfold piecesFrom
    split
    · next h =>
      subst h
      rw [ih]
      simpa [List.append_assoc] using join_append_pair accRev.reverse curRev.reverse cs
    · rw [ih]; simp [List.append_assoc]

theorem plus_not_mem_piecesFrom (curRev : List Char) (accRev : List (List Char))
    (text : List Char) (hcur : '+' ∉ curRev) (hacc : ∀ p ∈ accRev, '+' ∉ p) :
    ∀ p ∈ piecesFrom curRev accRev text, '+' ∉ p := by
  induction text generalizing curRev accRev with
  | nil =>
    intro p hp
    simp only [piecesFrom, List.mem_reverse, List.mem_cons] at hp
    rcases hp with rfl | hp
    · simpa using hcur
    · exact hacc p hp
  | cons c cs ih =>
    unfold piecesFrom
    split
    · apply ih [] (curRev.reverse :: accRev) (by simp)
      intro p hp
      simp only [List.mem_cons] at hp
      rcases hp with rfl | hp
      · simpa using hcur
      · exact hacc p hp
    · next hc =>
      exact ih (c :: curRev) accRev (by simp; exact ⟨fun e => hc e.symm, hcur⟩) hacc

theorem join_pieces (text : List Char) : join (pieces text) = text := by
  simp [pieces, join_piecesFrom, join]

theorem dropLast_append_getLast? (l : List (List Char)) (k : List Char) (h : l.getLast? = some k) :
    l.dropLast ++ [k] = l := by
  have hne : l ≠ [] := by intro e; subst e; simp at h
  have : l.getLast hne = k := by
    rw [List.getLast?_eq_some_getLast hne] at h; exact Option.some.inj h
  rw [← this]; exact List.dropLast_concat_getLast hne

theorem chord_some (text : List Char) :
    (chord text).all (fun (mods, key) =>
      join (mods ++ [key]) == text && (mods ++ [key]).all (fun p => !p.isEmpty && !p.contains '+')) := by
  unfold chord
  simp only
  split
  · rfl
  · next hany =>
    split
    · next k hk =>
      have e := dropLast_append_getLast? _ _ hk
      simp only [Option.all_some, e, join_pieces, beq_self_eq_true, Bool.true_and,
        List.all_eq_true, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff]
      intro p hp
      refine ⟨?_, ?_⟩
      · intro hp0; subst hp0
        apply hany
        simp only [List.any_eq_true]
        exact ⟨[], hp, rfl⟩
      · have := plus_not_mem_piecesFrom [] [] text (by simp) (by simp) p hp
        simpa using this
    · rfl

theorem chord_none (text : List Char) : chord text = none ↔ [] ∈ pieces text := by
  unfold chord
  simp only
  split
  · next h =>
    simp only [List.any_eq_true, List.isEmpty_iff] at h
    obtain ⟨p, hp, rfl⟩ := h
    simp [hp]
  · next h =>
    simp only [List.any_eq_true, List.isEmpty_iff, not_exists, not_and] at h
    have hne : (pieces text).getLast? ≠ none := by
      simp [pieces, piecesFrom_ne_nil]
    constructor
    · intro hn
      split at hn
      · contradiction
      · exact absurd ‹_› hne
    · intro hm; exact absurd rfl (h [] hm)

end model
