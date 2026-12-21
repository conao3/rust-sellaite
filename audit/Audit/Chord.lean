import Leanassay
import LeanRustGen.Embed.sellaite.h8018860ef218dbee.model

open Plausible

local instance : Arbitrary (List Char) where
  arbitrary := Gen.oneOf #[
    String.toList <$> Gen.elements ["", "+", "++", "a", "+a", "a+", "a+b", "a++b"] (by decide),
    Gen.listOf (Gen.elements "+ abcxyzABC09".toList (by decide))
  ]

#assay model.chord model.piecesFrom model.pieces
#assay model.mask model.Modifier.bit model.Modifier.xkbName
