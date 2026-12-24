leanfran::lean! {
    pub mod model;
    r#"
    inductive Intent where
      | ordinary
      | send
      | submit
      | purchase
      | password
      | navigate
      deriving DecidableEq, Repr

    structure Action where
      entersText : Bool
      activates : Bool
      submits : Bool
      deriving DecidableEq, Repr

    structure Element where
      passwordField : Bool
      textField : Bool
      sensitiveButton : Bool
      deriving DecidableEq, Repr

    inductive Probe where
      | failed
      | found (element : Element)
      deriving DecidableEq, Repr

    inductive OnFailure where
      | allow
      | approve
      | error
      deriving DecidableEq, Repr

    inductive Reason where
      | send
      | submit
      | purchase
      | password
      | navigation
      | passwordField
      | sensitiveButton
      | submitShortcut
      | unverified
      deriving DecidableEq, Repr

    inductive Verdict where
      | allow
      | approve (reason : Reason)
      | refuse
      deriving DecidableEq, Repr

    def declared (domainAllowed : Bool) : Intent → Option Reason
      | .ordinary => none
      | .send => some .send
      | .submit => some .submit
      | .purchase => some .purchase
      | .password => some .password
      | .navigate => if domainAllowed then none else some .navigation

    def detected (a : Action) (e : Element) : Option Reason :=
      if a.entersText && e.passwordField then some .passwordField
      else if a.activates && e.sensitiveButton then some .sensitiveButton
      else if a.submits && e.textField then some .submitShortcut
      else none

    def decidePolicy (intent : Intent) (domainAllowed : Bool) (action : Action)
        (onFailure : OnFailure) (probe : Probe) : Verdict :=
      match declared domainAllowed intent with
      | some reason => .approve reason
      | none =>
        match probe with
        | .found element =>
          match detected action element with
          | some reason => .approve reason
          | none => .allow
        | .failed =>
          match onFailure with
          | .allow => .allow
          | .approve => .approve .unverified
          | .error => .refuse

    theorem declared_none (domainAllowed : Bool) (intent : Intent) :
        declared domainAllowed intent = none ↔
          intent = .ordinary ∨ (intent = .navigate ∧ domainAllowed = true) := by
      cases intent <;> cases domainAllowed <;> decide

    theorem declared_reason (domainAllowed : Bool) (intent : Intent) :
        (declared domainAllowed intent).all (fun reason =>
          match intent with
          | .ordinary => false
          | .send => reason == .send
          | .submit => reason == .submit
          | .purchase => reason == .purchase
          | .password => reason == .password
          | .navigate => reason == .navigation) = true := by
      cases intent <;> cases domainAllowed <;> decide

    theorem detected_none (a : Action) (e : Element) :
        detected a e = none ↔
          (a.entersText && e.passwordField) = false ∧
          (a.activates && e.sensitiveButton) = false ∧
          (a.submits && e.textField) = false := by
      rcases a with ⟨a1, a2, a3⟩
      rcases e with ⟨e1, e2, e3⟩
      cases a1 <;> cases a2 <;> cases a3 <;> cases e1 <;> cases e2 <;> cases e3 <;> decide

    theorem detected_reason (a : Action) (e : Element) :
        (detected a e).all (fun reason =>
          match reason with
          | .passwordField => a.entersText && e.passwordField
          | .sensitiveButton => a.activates && e.sensitiveButton
          | .submitShortcut => a.submits && e.textField
          | _ => false) = true := by
      rcases a with ⟨a1, a2, a3⟩
      rcases e with ⟨e1, e2, e3⟩
      cases a1 <;> cases a2 <;> cases a3 <;> cases e1 <;> cases e2 <;> cases e3 <;> decide

    theorem detected_password (a : Action) (e : Element)
        (h : (a.entersText && e.passwordField) = true) : detected a e = some .passwordField := by
      simp [detected, h]

    theorem policy_declared (intent : Intent) (domainAllowed : Bool) (action : Action)
        (onFailure : OnFailure) (probe : Probe) (reason : Reason)
        (h : declared domainAllowed intent = some reason) :
        decidePolicy intent domainAllowed action onFailure probe = .approve reason := by
      simp [decidePolicy, h]

    theorem policy_found (intent : Intent) (domainAllowed : Bool) (action : Action)
        (onFailure : OnFailure) (element : Element) (h : declared domainAllowed intent = none) :
        decidePolicy intent domainAllowed action onFailure (.found element) =
          (match detected action element with | some reason => .approve reason | none => .allow) := by
      simp [decidePolicy, h]

    theorem policy_allow_after_failure (intent : Intent) (domainAllowed : Bool) (action : Action)
        (onFailure : OnFailure)
        (h : decidePolicy intent domainAllowed action onFailure .failed = .allow) :
        onFailure = .allow := by
      unfold decidePolicy at h
      cases onFailure <;> split at h <;> simp_all

    theorem policy_failed (intent : Intent) (domainAllowed : Bool) (action : Action)
        (onFailure : OnFailure) (h : declared domainAllowed intent = none) :
        decidePolicy intent domainAllowed action onFailure .failed =
          (match onFailure with
            | .allow => .allow | .approve => .approve .unverified | .error => .refuse) := by
      simp [decidePolicy, h]
    "#
}

pub use model::{Action, Element, Intent, OnFailure, Probe, Reason, Verdict, decide_policy};

pub fn parse_intent(name: &str) -> Option<Intent> {
    Some(match name {
        "ordinary" => Intent::Ordinary,
        "send" => Intent::Send,
        "submit" => Intent::Submit,
        "purchase" => Intent::Purchase,
        "password" => Intent::Password,
        "navigate" => Intent::Navigate,
        _ => return None,
    })
}

pub fn describe(reason: Reason) -> &'static str {
    match reason {
        Reason::Send => "send",
        Reason::Submit => "submit",
        Reason::Purchase => "purchase",
        Reason::Password => "password",
        Reason::Navigation => "navigation outside the allow list",
        Reason::PasswordField => "password field",
        Reason::SensitiveButton => "sensitive button",
        Reason::SubmitShortcut => "submit shortcut",
        Reason::Unverified => "target could not be checked",
    }
}
