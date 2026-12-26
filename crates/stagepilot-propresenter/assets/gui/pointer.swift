// ProPresenter Link: prints where the mouse pointer is: "pointer X Y". It reads the position and nothing else: it moves nothing, clicks
// nothing and types nothing. Run as `xcrun swift pointer.swift`. StagePilot reads it after each playlist step and again before the next,
// and stops when the pointer was moved in between (a person is using the computer).
import Foundation
import CoreGraphics

let here = CGEvent(source: nil)?.location ?? CGPoint(x: -1, y: -1)
print("pointer", Int(here.x.rounded()), Int(here.y.rounded()))
