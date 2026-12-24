leanfran::lean! {
    pub mod model;
    r#"
    inductive Pause where
      | running
      | paused
      | resuming
      deriving DecidableEq, Repr

    structure State where
      pause : Pause
      takeover : Bool
      userActive : Bool
      agentActive : Bool
      agentUsed : Bool
      deriving DecidableEq, Repr

    inductive Event where
      | stop
      | resume
      | takeOver
      | giveBack
      | orphaned
      | userActive
      | userIdle
      | agentActive
      | agentIdle
      deriving DecidableEq, Repr

    def idle (s : State) : Bool := !s.userActive && !s.agentUsed

    def blocked (s : State) : Bool := s.takeover || s.pause != .running

    def settle (s : State) : State :=
      if s.pause = .resuming && !s.takeover && idle s then { s with pause := .running } else s

    def step (s : State) : Event → State
      | .stop => { s with pause := .paused }
      | .resume =>
        if s.takeover || s.pause = .running then s else settle { s with pause := .resuming }
      | .takeOver =>
        if s.takeover then s
        else if s.agentActive then { s with pause := .paused, takeover := true, agentUsed := true }
        else { s with takeover := true }
      | .giveBack =>
        if s.takeover then settle { s with pause := .resuming, takeover := false } else s
      | .orphaned => if s.takeover then { s with pause := .paused, takeover := false } else s
      | .userActive => { s with pause := .paused, userActive := true }
      | .userIdle => settle { s with userActive := false }
      | .agentActive =>
        if s.takeover then { s with pause := .paused, agentActive := true, agentUsed := true }
        else { s with agentActive := true }
      | .agentIdle => settle { s with agentActive := false, agentUsed := false }

    def wellFormed (s : State) : Bool :=
      (!s.agentUsed || s.agentActive) && (!(s.takeover && s.agentActive) || s.agentUsed) &&
        (s.pause != .resuming || s.takeover || !idle s)

    theorem idle_iff (s : State) :
        idle s = true ↔ s.userActive = false ∧ s.agentUsed = false := by
      simp [idle]

    theorem blocked_iff (s : State) :
        blocked s = false ↔ s.takeover = false ∧ s.pause = .running := by
      simp [blocked]

    theorem step_wellFormed (s : State) (e : Event) (h : wellFormed s = true) :
        wellFormed (step s e) = true := by
      revert h
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem step_unblocks (s : State) (e : Event) (h : blocked s = true)
        (h' : blocked (step s e) = false) :
        idle (step s e) = true ∧ (s.pause = .resuming ∨ e = .resume ∨ e = .giveBack) := by
      revert h h'
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem paused_stays (s : State) (e : Event) (h : s.pause = .paused)
        (hr : e ≠ .resume) (hg : e ≠ .giveBack) : (step s e).pause = .paused := by
      revert h hr hg
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem user_input_pauses (s : State) :
        (step s .stop).pause = .paused ∧ (step s .userActive).pause = .paused ∧
          idle (step s .userActive) = false ∧
          (s.takeover = true → (step s .agentActive).pause = .paused ∧
            idle (step s .agentActive) = false) := by
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> decide

    theorem agent_input_keeps_pause (s : State) (h : s.takeover = false) :
        (step s .agentActive).pause = s.pause ∧ idle (step s .agentActive) = idle s := by
      revert h
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> decide

    theorem step_seats (s : State) (e : Event) :
        (step s e).userActive =
          (match e with | .userActive => true | .userIdle => false | _ => s.userActive) ∧
        (step s e).agentActive =
          (match e with | .agentActive => true | .agentIdle => false | _ => s.agentActive) := by
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem step_takeover (s : State) (e : Event) :
        (step s e).takeover =
          (match e with | .takeOver => true | .giveBack | .orphaned => false | _ => s.takeover) := by
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem step_agentUsed (s : State) (e : Event) :
        (step s e).agentUsed =
          (match e with
            | .takeOver => s.agentUsed || (!s.takeover && s.agentActive)
            | .agentActive => s.agentUsed || s.takeover
            | .agentIdle => false
            | _ => s.agentUsed) := by
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide

    theorem step_pause (s : State) (e : Event) :
        (step s e).pause =
          (match e with
            | .stop | .userActive => .paused
            | .resume =>
              if s.takeover || s.pause = .running then s.pause
              else if idle s then .running else .resuming
            | .takeOver => if !s.takeover && s.agentActive then .paused else s.pause
            | .giveBack =>
              if !s.takeover then s.pause else if idle s then .running else .resuming
            | .orphaned => if s.takeover then .paused else s.pause
            | .agentActive => if s.takeover then .paused else s.pause
            | .userIdle =>
              if s.pause = .resuming && !s.takeover && !s.agentUsed then .running else s.pause
            | .agentIdle =>
              if s.pause = .resuming && !s.takeover && !s.userActive then .running
              else s.pause) := by
      rcases s with ⟨p, t, u, a, g⟩
      cases p <;> cases t <;> cases u <;> cases a <;> cases g <;> cases e <;> decide
    "#
}

pub use model::{Event, Pause, State, idle, step};
