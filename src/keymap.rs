leanfran::lean! {
    pub mod model;
    r#"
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
    "#
}

use crate::chord::{self, Modifier};

const FIRST_KEYCODE: u32 = 9;

const LAST_KEYCODE: u32 = 255;

pub const CAPACITY: usize = (LAST_KEYCODE - FIRST_KEYCODE + 1) as usize;

const MODIFIER_KEYS: [(Modifier, &str); 4] = [
    (Modifier::Shift, "Shift_L"),
    (Modifier::Control, "Control_L"),
    (Modifier::Alt, "Alt_L"),
    (Modifier::Logo, "Super_L"),
];

const NAMED_KEYS: [&str; 12] = [
    "Delete",
    "Insert",
    "Home",
    "End",
    "Page_Up",
    "Page_Down",
    "Left",
    "Right",
    "Up",
    "Down",
    "Menu",
    "Print",
];

const FUNCTION_KEYS: usize = 24;

const RESERVED: usize = MODIFIER_KEYS.len() + NAMED_KEYS.len() + FUNCTION_KEYS;

fn named_keysyms() -> impl Iterator<Item = String> {
    NAMED_KEYS
        .iter()
        .map(|k| k.to_string())
        .chain((1..=FUNCTION_KEYS).map(|n| format!("F{n}")))
}

pub fn named_key(keysym: &str) -> Option<u32> {
    named_keysyms()
        .position(|k| k == keysym)
        .map(|i| (MODIFIER_KEYS.len() + i + 1) as u32)
}

pub fn base() -> Vec<char> {
    (' '..='~').chain(['\n', '\t', '\u{8}', '\u{1b}']).collect()
}

pub fn chunks(text: &[char]) -> Vec<Vec<char>> {
    let cap = CAPACITY - RESERVED - base().len();
    model::split(leanfran::Nat::from(cap as u64), text.to_vec())
}

pub fn slots(text: &[char]) -> Vec<char> {
    model::slots(text.to_vec())
}

pub fn layout(piece: &[char]) -> Vec<char> {
    slots(&[base(), piece.to_vec()].concat())
}

pub fn evdev_key(slots: &[char], c: char) -> Option<u32> {
    model::evdev_key(slots.to_vec(), c)
        .map(|key| u64::try_from(key).expect("a key below the keymap capacity") as u32)
}

pub fn char_key(chars: &[char], c: char) -> Option<u32> {
    evdev_key(chars, c).map(|key| key + RESERVED as u32)
}

/// The control characters of `text` that no key types, each once. Only
/// newline, tab, backspace and escape have a keysym.
pub fn untypable(text: &str) -> Vec<char> {
    let base = base();
    let controls: Vec<char> = text
        .chars()
        .filter(|c| c.is_control() && !base.contains(c))
        .collect();
    slots(&controls)
}

fn keysym(c: char) -> String {
    match c {
        '\n' => "Return".to_string(),
        '\t' => "Tab".to_string(),
        '\u{8}' => "BackSpace".to_string(),
        '\u{1b}' => "Escape".to_string(),
        c => format!("U{:04X}", c as u32),
    }
}

fn levels(c: char) -> String {
    if c.is_ascii_lowercase() {
        format!("{}, {}", keysym(c), keysym(c.to_ascii_uppercase()))
    } else {
        keysym(c)
    }
}

pub fn source(chars: &[char]) -> String {
    let mut keys: Vec<(String, Option<String>)> = MODIFIER_KEYS
        .iter()
        .map(|(modifier, key)| {
            (
                key.to_string(),
                Some(chord::model::modifier_xkb_name(*modifier)),
            )
        })
        .collect();
    keys.extend(named_keysyms().map(|k| (k, None)));
    keys.extend(chars.iter().map(|c| (levels(*c), None)));
    render(&keys)
}

fn render(keys: &[(String, Option<String>)]) -> String {
    let mut codes = String::new();
    let mut symbols = String::new();
    for (i, (levels, modifier)) in keys.iter().enumerate() {
        let code = FIRST_KEYCODE + i as u32;
        codes.push_str(&format!("    <K{code}> = {code};\n"));
        symbols.push_str(&format!("    key <K{code}> {{ [ {levels} ] }};\n"));
        if let Some(modifier) = modifier {
            symbols.push_str(&format!("    modifier_map {modifier} {{ <K{code}> }};\n"));
        }
    }
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes \"sellaite\" {{\n    minimum = 8;\n    maximum = {LAST_KEYCODE};\n{codes}}};\n\
         xkb_types \"sellaite\" {{ include \"complete\" }};\n\
         xkb_compatibility \"sellaite\" {{ include \"complete\" }};\n\
         xkb_symbols \"sellaite\" {{\n{symbols}}};\n\
         }};\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newline_tab_backspace_and_escape_are_typable_control_characters() {
        assert_eq!(untypable("a\n\t\u{8}\u{1b}~\u{e9}\u{65e5}\u{301}"), []);
        assert_eq!(
            untypable("a\r\nb\r\0\u{7f}\u{85}"),
            ['\r', '\0', '\u{7f}', '\u{85}']
        );
    }

    #[test]
    fn every_character_has_a_distinct_key() {
        let text: Vec<char> = "hello, world\n".chars().collect();
        let slots = slots(&text);
        let mut keys: Vec<u32> = text
            .iter()
            .map(|c| evdev_key(&slots, *c).unwrap())
            .collect();
        assert_eq!(evdev_key(&slots, 'h'), Some(1));
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), slots.len());
    }

    #[test]
    fn chunks_cover_the_text_within_capacity() {
        let text: Vec<char> = (0..600u32)
            .map(|i| char::from_u32(0x4e00 + i % 400).unwrap())
            .chain("ascii text".chars())
            .collect();
        let pieces = chunks(&text);
        assert_eq!(pieces.concat(), text);
        assert!(
            pieces
                .iter()
                .all(|p| layout(p).len() + RESERVED <= CAPACITY)
        );
        assert!(pieces.len() > 1);
    }

    #[test]
    fn the_layout_keeps_the_base_keys_in_place() {
        let base = base();
        assert_eq!(slots(&base), base);
        for piece in ["", "hello, world\n", "あいう abc", "\u{1b}é"] {
            let piece: Vec<char> = piece.chars().collect();
            let chars = layout(&piece);
            assert_eq!(chars[..base.len()], base[..]);
            for c in &piece {
                let key = char_key(&chars, *c).unwrap();
                assert!(key > RESERVED as u32);
                assert_eq!(chars[(key as usize) - RESERVED - 1], *c);
            }
        }
        assert_eq!(layout(&['a', '~']), base);
        assert_eq!(char_key(&base, ' '), Some(RESERVED as u32 + 1));
    }

    #[test]
    fn named_keys_follow_the_modifier_keys() {
        assert_eq!(named_key("Delete"), Some(5));
        assert_eq!(named_key("F24"), Some(RESERVED as u32));
        assert_eq!(named_key("Return"), None);
    }

    #[test]
    fn keymap_names_unicode_control_named_and_modifier_keys() {
        let source = source(&layout(&['a', '\n', 'あ']));
        assert!(source.contains("<K9> = 9;"));
        assert!(source.contains("key <K9> { [ Shift_L ] };"));
        assert!(source.contains("key <K10> { [ Control_L ] };"));
        assert!(source.contains("modifier_map Control { <K10> };"));
        assert!(source.contains("modifier_map Mod4 { <K12> };"));
        assert!(source.contains("key <K13> { [ Delete ] };"));
        assert!(source.contains("key <K48> { [ F24 ] };"));
        assert!(source.contains("key <K49> { [ U0020 ] };"));
        assert!(source.contains("key <K82> { [ U0041 ] };"));
        assert!(source.contains("key <K113> { [ U0060 ] };"));
        assert!(source.contains("key <K114> { [ U0061, U0041 ] };"));
        assert!(source.contains("key <K139> { [ U007A, U005A ] };"));
        assert!(source.contains("key <K140> { [ U007B ] };"));
        assert!(source.contains("key <K144> { [ Return ] };"));
        assert!(source.contains("key <K148> { [ U3042 ] };"));
        assert!(super::source(&layout(&['é'])).contains("key <K148> { [ U00E9 ] };"));
    }

    #[test]
    fn chunks_handle_long_inputs_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let ascii: Vec<char> = (0..50_000)
                    .map(|i| (b'a' + (i % 26) as u8) as char)
                    .collect();
                let single = chunks(&ascii);
                assert_eq!(single.len(), 1);
                assert_eq!(single[0], ascii);

                let cjk: Vec<char> = (0..50_000u32)
                    .map(|i| char::from_u32(0x4e00 + i % 500).unwrap())
                    .collect();
                let many = chunks(&cjk);
                assert!(many.len() > 400);
                assert_eq!(many.concat(), cjk);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
