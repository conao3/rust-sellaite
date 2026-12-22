namespace model

def addSlot (acc : List Char) (c : Char) : List Char :=
  if c ∈ acc then acc else acc ++ [c]

def slotsFrom (accRev : List Char) : List Char → List Char
  | [] => accRev.reverse
  | c :: cs => slotsFrom (if c ∈ accRev then accRev else c :: accRev) cs

def slots (text : List Char) : List Char := slotsFrom [] text

def positionFrom (c : Char) (i : Nat) : List Char → Option Nat
  | [] => none
  | s :: ss => if s = c then some i else positionFrom c (i + 1) ss

def position (c : Char) (l : List Char) : Option Nat := positionFrom c 0 l

def evdevKey (slots : List Char) (c : Char) : Option Nat := (position c slots).map (· + 1)

def chunksFrom (cap : Nat) (curRev : List Char) (seen : List Char)
    (accRev : List (List Char)) : List Char → List (List Char)
  | [] =>
    if curRev = [] then accRev.reverse
    else (curRev.reverse :: accRev).reverse
  | c :: cs =>
    if c ∈ seen then chunksFrom cap (c :: curRev) seen accRev cs
    else if seen.length < cap then chunksFrom cap (c :: curRev) (c :: seen) accRev cs
    else chunksFrom cap [c] [c] (curRev.reverse :: accRev) cs

def split (cap : Nat) (text : List Char) : List (List Char) :=
  chunksFrom cap [] [] [] text

def chained (cap : Nat) : List (List Char) → Bool
  | p :: q :: r =>
    (slots p).length == cap && (q.head?.all fun c => !p.contains c) && chained cap (q :: r)
  | _ => true

theorem mem_addSlot (acc : List Char) (c d : Char) : d ∈ addSlot acc c ↔ d ∈ acc ∨ d = c := by
  unfold addSlot; split <;> simp_all

theorem nodup_addSlot (acc : List Char) (c : Char) (h : acc.Nodup) : (addSlot acc c).Nodup := by
  unfold addSlot; split
  · exact h
  · rw [List.nodup_append]; simp_all
    intro a ha hac; subst hac; contradiction

theorem mem_slotsFrom (accRev text : List Char) (d : Char) :
    d ∈ slotsFrom accRev text ↔ d ∈ accRev ∨ d ∈ text := by
  induction text generalizing accRev with
  | nil => simp [slotsFrom]
  | cons c cs ih =>
    unfold slotsFrom
    rw [ih]
    by_cases hc : c ∈ accRev
    · simp only [hc, ite_true, List.mem_cons]
      constructor
      · rintro (h | h)
        · exact Or.inl h
        · exact Or.inr (Or.inr h)
      · rintro (h | rfl | h)
        · exact Or.inl h
        · exact Or.inl hc
        · exact Or.inr h
    · simp only [hc, ite_false, List.mem_cons]
      constructor
      · rintro ((rfl | h) | h)
        · exact Or.inr (Or.inl rfl)
        · exact Or.inl h
        · exact Or.inr (Or.inr h)
      · rintro (h | rfl | h)
        · exact Or.inl (Or.inr h)
        · exact Or.inl (Or.inl rfl)
        · exact Or.inr h

theorem nodup_reverse : ∀ (l : List Char), l.Nodup → l.reverse.Nodup
  | [], _ => List.nodup_nil
  | c :: cs, h => by
    obtain ⟨hc, hcs⟩ := List.nodup_cons.mp h
    simp only [List.reverse_cons, List.nodup_append]
    refine ⟨nodup_reverse cs hcs, by simp, ?_⟩
    intro a ha b hb hab; subst hab
    simp only [List.mem_reverse] at ha
    simp only [List.mem_singleton] at hb; subst hb
    exact hc ha

theorem nodup_slotsFrom (accRev text : List Char) (h : accRev.Nodup) :
    (slotsFrom accRev text).Nodup := by
  induction text generalizing accRev with
  | nil => simpa [slotsFrom] using nodup_reverse accRev h
  | cons c cs ih =>
    unfold slotsFrom
    split
    · exact ih accRev h
    · next hc => exact ih (c :: accRev) (List.nodup_cons.mpr ⟨hc, h⟩)

theorem positionFrom_add (c : Char) (i : Nat) (l : List Char) :
    positionFrom c i l = (positionFrom c 0 l).map (i + ·) := by
  induction l generalizing i with
  | nil => simp [positionFrom]
  | cons s ss ih =>
    by_cases h : s = c
    · simp [positionFrom, h]
    · simp only [positionFrom, h, ite_false]
      rw [ih (i + 1), ih 1]
      cases positionFrom c 0 ss with
      | none => rfl
      | some k => simp; omega

theorem position_cons (c s : Char) (ss : List Char) :
    position c (s :: ss) = if s = c then some 0 else (position c ss).map (· + 1) := by
  unfold position
  by_cases h : s = c
  · simp [positionFrom, h]
  · simp only [positionFrom, h, ite_false]
    rw [positionFrom_add]
    cases positionFrom c 0 ss with
    | none => rfl
    | some k => simp; omega

theorem position_isSome (c : Char) (l : List Char) : (position c l).isSome ↔ c ∈ l := by
  induction l with
  | nil => simp [position, positionFrom]
  | cons s ss ih =>
    rw [position_cons]
    by_cases h : s = c
    · simp [h]
    · simp only [h, ite_false, Option.isSome_map, ih, List.mem_cons]
      constructor
      · exact Or.inr
      · rintro (h' | h')
        · exact absurd h'.symm h
        · exact h'

theorem position_get (c : Char) (l : List Char) :
    (position c l).all (fun i => l[i]? == some c) := by
  induction l with
  | nil => simp [position, positionFrom]
  | cons s ss ih =>
    rw [position_cons]
    by_cases h : s = c
    · simp [h]
    · simp only [h, ite_false]
      cases hp : position c ss <;> simp_all

theorem evdevKey_isSome (text : List Char) (c : Char) :
    (evdevKey (slots text) c).isSome ↔ c ∈ text := by
  simp [evdevKey, position_isSome, slots, mem_slotsFrom]

theorem evdevKey_slot (text : List Char) (c : Char) :
    (evdevKey (slots text) c).all (fun k => 0 < k && (slots text)[k - 1]? == some c) := by
  have := position_get c (slots text)
  unfold evdevKey
  cases h : position c (slots text) <;> simp_all

theorem slots_nodup (text : List Char) : (slots text).Nodup :=
  nodup_slotsFrom [] text List.nodup_nil

theorem slotsFrom_snoc (accRev l : List Char) (c : Char) :
    slotsFrom accRev (l ++ [c]) = addSlot (slotsFrom accRev l) c := by
  induction l generalizing accRev with
  | nil =>
    simp only [List.nil_append, slotsFrom, addSlot, List.mem_reverse]
    split <;> simp
  | cons d ds ih =>
    simp only [List.cons_append, slotsFrom]
    exact ih _

theorem slots_snoc (l : List Char) (c : Char) : slots (l ++ [c]) = addSlot (slots l) c :=
  slotsFrom_snoc [] l c

theorem chunksFrom_acc (cap : Nat) (curRev seen : List Char)
    (accRev : List (List Char)) (text : List Char) :
    chunksFrom cap curRev seen accRev text =
      accRev.reverse ++ chunksFrom cap curRev seen [] text := by
  induction text generalizing curRev seen accRev with
  | nil =>
    unfold chunksFrom
    split <;> simp
  | cons c cs ih =>
    unfold chunksFrom
    split
    · exact ih (c :: curRev) seen accRev
    · split
      · exact ih (c :: curRev) (c :: seen) accRev
      · rw [ih [c] [c] (curRev.reverse :: accRev), ih [c] [c] [curRev.reverse]]
        simp [List.append_assoc]

theorem flatten_chunksFrom (cap : Nat) (curRev seen : List Char)
    (accRev : List (List Char)) (text : List Char) :
    (chunksFrom cap curRev seen accRev text).flatten =
      accRev.reverse.flatten ++ curRev.reverse ++ text := by
  induction text generalizing curRev seen accRev with
  | nil =>
    unfold chunksFrom
    split <;> simp_all
  | cons c cs ih =>
    unfold chunksFrom
    split
    · rw [ih]; simp [List.append_assoc]
    · split
      · rw [ih]; simp [List.append_assoc]
      · rw [ih]; simp [List.append_assoc]

theorem flatten_split (cap : Nat) (text : List Char) : (split cap text).flatten = text := by
  simp [split, flatten_chunksFrom]

theorem chunksFrom_spec (cap : Nat) (hcap : 0 < cap) (cs curRev seen : List Char)
    (hseen : seen = (slots curRev.reverse).reverse) (hle : seen.length ≤ cap) :
    (∀ p ∈ chunksFrom cap curRev seen [] cs, p ≠ [] ∧ (slots p).length ≤ cap) ∧
    chained cap (chunksFrom cap curRev seen [] cs) = true ∧
    (curRev ≠ [] → ∃ t r, chunksFrom cap curRev seen [] cs = (curRev.reverse ++ t) :: r) := by
  induction cs generalizing curRev seen with
  | nil =>
    unfold chunksFrom
    by_cases h : curRev = []
    · simp [h, chained]
    · simp only [h, ite_false, List.reverse_singleton]
      have hrev : curRev.reverse ≠ [] := by simpa using h
      have hlen : (slots curRev.reverse).length ≤ cap := by
        have := congrArg List.length hseen
        simp at this
        omega
      refine ⟨?_, by simp [chained], fun _ => ⟨[], [], by simp⟩⟩
      intro p hp; simp at hp; subst hp; exact ⟨hrev, hlen⟩
  | cons c cs ih =>
    unfold chunksFrom
    by_cases hc : c ∈ seen
    · simp only [hc, ite_true]
      have hc' : c ∈ slots curRev.reverse := by
        rw [hseen, List.mem_reverse] at hc; exact hc
      have hs : seen = (slots (c :: curRev).reverse).reverse := by
        simp [slots_snoc, addSlot, hc', hseen]
      obtain ⟨h1, h2, h3⟩ := ih (c :: curRev) seen hs hle
      refine ⟨h1, h2, fun _ => ?_⟩
      obtain ⟨t, r, e⟩ := h3 (by simp)
      exact ⟨[c] ++ t, r, by simpa [List.append_assoc] using e⟩
    · simp only [hc, ite_false]
      have hc' : c ∉ slots curRev.reverse := by
        intro m; apply hc; rw [hseen, List.mem_reverse]; exact m
      by_cases hl : seen.length < cap
      · simp only [hl, ite_true]
        have hs : c :: seen = (slots (c :: curRev).reverse).reverse := by
          simp [slots_snoc, addSlot, hc', hseen]
        obtain ⟨h1, h2, h3⟩ := ih (c :: curRev) (c :: seen) hs (by simp; omega)
        refine ⟨h1, h2, fun _ => ?_⟩
        obtain ⟨t, r, e⟩ := h3 (by simp)
        exact ⟨[c] ++ t, r, by simpa [List.append_assoc] using e⟩
      · simp only [hl, ite_false]
        rw [chunksFrom_acc cap [c] [c] [curRev.reverse] cs]
        simp only [List.reverse_singleton, List.singleton_append]
        have hs : [c] = (slots [c].reverse).reverse := by
          simp [slots, slotsFrom]
        obtain ⟨h1, h2, h3⟩ := ih [c] [c] hs (by simp; omega)
        have hcur : curRev.reverse ≠ [] := by
          intro e; apply hl
          have hnil : curRev = [] := List.reverse_eq_nil_iff.mp e
          rw [hseen, hnil]; simp [slots, slotsFrom]; exact hcap
        have hlen : (slots curRev.reverse).length = seen.length := by
          have := congrArg List.length hseen
          simpa using this.symm
        obtain ⟨t, r, e⟩ := h3 (by simp)
        refine ⟨?_, ?_, fun _ => ⟨[], chunksFrom cap [c] [c] [] cs, by simp⟩⟩
        · intro p hp
          simp only [List.mem_cons] at hp
          rcases hp with rfl | hp
          · exact ⟨hcur, by omega⟩
          · exact h1 p hp
        · rw [e]; rw [e] at h2
          have hcs : c ∉ curRev := by
            intro m; apply hc'
            exact (mem_slotsFrom [] curRev.reverse c).2 (Or.inr (List.mem_reverse.mpr m))
          simp only [chained, Bool.and_eq_true, beq_iff_eq]
          refine ⟨⟨by omega, ?_⟩, h2⟩
          simp [hcs]

theorem split_fits (cap : Nat) (text : List Char) (hcap : 0 < cap) :
    (split cap text).all (fun p => !p.isEmpty && (slots p).length ≤ cap) := by
  have := (chunksFrom_spec cap hcap text [] [] (by simp [slots, slotsFrom]) (by simp)).1
  simp only [List.all_eq_true, Bool.and_eq_true, Bool.not_eq_true', List.isEmpty_eq_false_iff,
    decide_eq_true_eq]
  exact fun p hp => this p hp

theorem split_chained (cap : Nat) (text : List Char) (hcap : 0 < cap) :
    chained cap (split cap text) = true :=
  (chunksFrom_spec cap hcap text [] [] (by simp [slots, slotsFrom]) (by simp)).2.1

end model
