#!/usr/bin/env python3
"""Build the PowerPoint timing corpus: small decks whose animations and
transitions are written by PowerPoint itself, so parsers and writers are
tested against what PowerPoint really saves, never against XML we imagined.

Each deck is made in two steps:
  1. python-pptx lays out the slides and named shapes (no animation).
  2. PowerPoint for Mac opens that file in the background, adds the effects
     and transitions through its own scripting model, and saves in place.

Run on a Mac with Microsoft PowerPoint, with a Python that has python-pptx:

    python make_corpus.py [deck ...]        # all decks, or the ones named

It writes ../decks/<name>.pptx. PowerPoint is never brought to the front and
only the files this script opened are touched. A statement PowerPoint refuses
is reported and skipped, and the deck is still saved: read the report.
"""

import os
import subprocess
import sys
import tempfile
import time

from pptx import Presentation
from pptx.chart.data import CategoryChartData
from pptx.enum.chart import XL_CHART_TYPE
from pptx.enum.shapes import MSO_CONNECTOR, MSO_SHAPE
from pptx.enum.text import MSO_AUTO_SIZE
from pptx.util import Inches, Pt

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.normpath(os.path.join(HERE, "..", "decks"))

# --- the corpus --------------------------------------------------------------
#
# A deck is a list of slides. A slide has:
#   shapes: [(name, kind, {box?, text?, rot?, fill?, line?})]   kind: rect oval text
#           table chart picture group line; fill: gradient | picture; line: width in pt
#   fx:     [(shape, effect, trigger, {dir?, exit?, dur?, level?, amount?, size?, autorev?, color?, to?, path?})]
#           amount: a spin's degrees, a wheel's spokes; size: a grow's percent; autorev: plays back
#           color: (r, g, b) a colour effect changes to; path: a motion path's string
#           to: DrawingML a colour effect's p:to is rewritten to after PowerPoint's save
#           (its scripting sets only RGB), then saved again by PowerPoint, which keeps it
#           (dur and color apply to every effect one add makes: by paragraph, several)
#           effect: PowerPoint's own name after "animation type"
#           trigger: click | with | after
#   transition: {effect, dur?, advance?}          effect: after "entry effect"
#   interactive: [(trigger shape, shape, effect)] an on-shape-click sequence


def grid(i, n):
    """A box for the i-th of n shapes: a row, or two rows past five."""
    cols = n if n <= 5 else (n + 1) // 2
    row, col = divmod(i, cols)
    w = 12.3 / cols
    return (0.5 + col * w, 1.2 + row * 2.9, w - 0.4, 2.2)


def row(names, kind="rect"):
    return [(n, kind, {}) for n in names]


ACCENT2 = '<a:schemeClr val="accent2">%s</a:schemeClr>'
THREE = ["First point", "Second point", "Third point"]

# A font no system ships: PowerPoint and browsers each substitute their own.
MISSING_FONT = "Chimaera Corpus Missing Sans"
LONG = [
    "A first point that runs on long enough to wrap across the width of its box",
    "A second point, with more words than the box was drawn to hold at first",
    "Third: the box grows to fit, so its drawn height is not the file's height",
    "Fourth, carrying on in the same way so the text keeps pushing downwards",
    "Fifth, still more words, measured in whatever font stands in for the missing one",
    "Sixth and last, which ends the list a good way below where the box began",
]

DECKS = {
    "entrances": [
        {
            "shapes": row(["Appear", "Fade", "Zoom", "Float", "Dissolve"]),
            "fx": [
                ("Appear", "appear", "click", {}),
                ("Fade", "fade", "click", {}),
                ("Zoom", "zoom", "click", {}),
                ("Float", "ascend", "click", {}),
                ("Dissolve", "dissolve", "click", {}),
            ],
        },
        {
            "shapes": row(["FlyBottom", "FlyLeft", "FlyRight", "FlyTop"]),
            "fx": [
                ("FlyBottom", "fly", "click", {"dir": "down"}),
                ("FlyLeft", "fly", "click", {"dir": "left"}),
                ("FlyRight", "fly", "click", {"dir": "right"}),
                ("FlyTop", "fly", "click", {"dir": "up"}),
            ],
        },
        {
            "shapes": row(["WipeBottom", "WipeLeft", "WipeRight", "WipeTop"]),
            "fx": [
                ("WipeBottom", "wipe", "click", {"dir": "down"}),
                ("WipeLeft", "wipe", "click", {"dir": "left"}),
                ("WipeRight", "wipe", "click", {"dir": "right"}),
                ("WipeTop", "wipe", "click", {"dir": "up"}),
            ],
        },
        {
            "shapes": row(["Split", "Wheel", "Circle", "Box", "Blinds", "Boomerang"]),
            "fx": [
                ("Split", "split", "click", {}),
                ("Wheel", "wheel", "click", {}),
                ("Circle", "circle", "click", {}),
                ("Box", "box", "click", {}),
                ("Blinds", "blinds", "click", {}),
                ("Boomerang", "boomerang", "click", {}),
            ],
        },
    ],
    "exits-emphasis": [
        {
            "shapes": row(["FadeOut", "FlyOut", "WipeOut", "ZoomOut", "Disappear"]),
            "fx": [
                ("FadeOut", "fade", "click", {"exit": True}),
                ("FlyOut", "fly", "click", {"exit": True, "dir": "left"}),
                ("WipeOut", "wipe", "click", {"exit": True, "dir": "up"}),
                ("ZoomOut", "zoom", "click", {"exit": True}),
                ("Disappear", "appear", "click", {"exit": True}),
            ],
        },
        {
            "shapes": row(["Grow", "Spin", "Transparency", "Teeter", "FillColor", "Darken"]),
            "fx": [
                ("Grow", "grow shrink", "click", {}),
                ("Spin", "spin", "click", {}),
                ("Transparency", "transparency", "click", {}),
                ("Teeter", "teeter", "click", {}),
                ("FillColor", "change fill color", "click", {}),
                ("Darken", "darken", "click", {}),
            ],
        },
        {
            # In, emphasised, then out: one shape through all three classes.
            "shapes": row(["Lifecycle", "Bystander"]),
            "fx": [
                ("Lifecycle", "fade", "click", {}),
                ("Lifecycle", "spin", "click", {}),
                ("Lifecycle", "fade", "click", {"exit": True}),
            ],
        },
    ],
    "paragraphs": [
        {
            "shapes": [("Title", "text", {"text": ["Builds by paragraph"], "box": (0.6, 0.4, 12, 1)}),
                       ("Body", "text", {"text": THREE, "box": (0.6, 1.8, 12, 4)})],
            "fx": [("Body", "fade", "click", {"level": "first"})],
        },
        {
            "shapes": [("Body", "text", {"text": ["Top one", (1, "Child a"), (1, "Child b"), "Top two", (1, "Child c")],
                                         "box": (0.6, 1.0, 12, 5)})],
            "fx": [("Body", "wipe", "click", {"level": "first", "dir": "left"})],
        },
        {
            "shapes": [("Body", "text", {"text": ["Top one", (1, "Child a"), (1, "Child b"), "Top two"],
                                         "box": (0.6, 1.0, 12, 5)})],
            "fx": [("Body", "appear", "click", {"level": "second"})],
        },
        {
            # The whole box at once, beside a box that is never animated.
            "shapes": [("Whole", "text", {"text": THREE, "box": (0.6, 1.0, 5.8, 5)}),
                       ("Still", "text", {"text": THREE, "box": (6.9, 1.0, 5.8, 5)})],
            "fx": [("Whole", "fade", "click", {})],
        },
    ],
    "triggers": [
        {
            "shapes": row(["A", "B", "C", "D"]),
            "fx": [
                ("A", "fade", "click", {}),
                ("B", "fade", "with", {}),
                ("C", "fade", "after", {}),
                ("D", "fly", "click", {"dur": 2.0, "dir": "left"}),
            ],
        },
        {
            # Nothing waits for a click: the slide starts by itself.
            "shapes": row(["OnLoad", "ThenThis", "ClickMe"]),
            "fx": [
                ("OnLoad", "fade", "with", {}),
                ("ThenThis", "wipe", "after", {"dir": "left"}),
                ("ClickMe", "zoom", "click", {}),
            ],
        },
        {
            "shapes": row(["Chain1", "Chain2", "Chain3", "Chain4"]),
            "fx": [
                ("Chain1", "appear", "click", {}),
                ("Chain2", "fade", "after", {"dur": 0.25}),
                ("Chain3", "fade", "after", {"dur": 1.5}),
                ("Chain4", "fade", "with", {}),
            ],
            "transition": {"effect": "fade", "advance": 3.0},
        },
    ],
    "paths": [
        {
            "shapes": row(["Right", "Down", "Diagonal", "Arc", "Circle"]),
            "fx": [
                ("Right", "right path", "click", {}),
                ("Down", "down path", "click", {}),
                ("Diagonal", "diagonal down right path", "click", {}),
                ("Arc", "arc up path", "click", {}),
                ("Circle", "circle path", "click", {}),
            ],
        },
        {
            # A path after an entrance, then away: offsets must add up.
            "shapes": row(["Mover", "Stay"]),
            "fx": [
                ("Mover", "fade", "click", {}),
                ("Mover", "right path", "click", {}),
                ("Mover", "down path", "click", {}),
            ],
        },
    ],
    "objects": [
        {
            "shapes": [("Pic", "picture", {"box": (0.6, 1.0, 3, 2.2)}),
                       ("Table", "table", {"box": (4.0, 1.0, 4, 2.2)}),
                       ("Chart", "chart", {"box": (8.4, 1.0, 4.4, 3.2)}),
                       ("Group", "group", {"box": (0.6, 4.2, 3, 2.2)}),
                       ("Line", "line", {"box": (4.0, 4.6, 4, 1.2)}),
                       ("Rotated", "rect", {"box": (8.6, 4.6, 2.4, 1.4), "rot": 30})],
            "fx": [
                ("Pic", "fade", "click", {}),
                ("Table", "wipe", "click", {"dir": "left"}),
                ("Chart", "fade", "click", {}),
                ("Group", "zoom", "click", {}),
                ("Line", "wipe", "click", {"dir": "left"}),
                ("Rotated", "fly", "click", {"dir": "down"}),
            ],
        },
    ],
    "interactive": [
        {
            "shapes": row(["Button", "Reveal", "Normal"]),
            "fx": [("Normal", "fade", "click", {})],
            "interactive": [("Button", "Reveal", "appear")],
        },
    ],
    "transitions": [
        {"shapes": row(["One"])},
        {"shapes": row(["Fade"]), "transition": {"effect": "fade"}},
        {"shapes": row(["FadeBlack"]), "transition": {"effect": "fade black", "dur": 1.5}},
        {"shapes": row(["PushLeft"]), "transition": {"effect": "push left"}},
        {"shapes": row(["PushUp"]), "transition": {"effect": "push up"}},
        {"shapes": row(["WipeRight"]), "transition": {"effect": "wipe right"}},
        {"shapes": row(["Cut"]), "transition": {"effect": "cut"}},
        {"shapes": row(["Unsupported"]), "transition": {"effect": "checkerboard across"}},
        {"shapes": row(["Auto"]), "transition": {"effect": "fade", "advance": 2.0}},
    ],
    "morph": [
        {
            "shapes": [("Box", "rect", {"box": (0.6, 0.8, 2.4, 1.4)}),
                       ("Dot", "oval", {"box": (4.0, 0.8, 1.4, 1.4)}),
                       ("Label", "text", {"text": ["Alpha"], "box": (6.4, 0.8, 4, 1)}),
                       ("!!Hero", "rect", {"box": (0.6, 4.4, 2, 2)}),
                       ("Leaves", "rect", {"box": (9.6, 4.4, 2.4, 1.4)})],
        },
        {
            "shapes": [("Box", "rect", {"box": (8.6, 4.6, 3.6, 2.1)}),
                       ("Dot", "oval", {"box": (1.0, 4.6, 2.2, 2.2)}),
                       ("Label", "text", {"text": ["Alpha beta"], "box": (0.6, 0.6, 6, 1)}),
                       ("!!Hero", "oval", {"box": (5.6, 2.6, 2.4, 2.4), "rot": 45}),
                       ("Arrives", "rect", {"box": (9.6, 0.8, 2.4, 1.4)})],
            "transition": {"effect": "morph by object", "dur": 1.5},
        },
        {
            "shapes": [("Label", "text", {"text": ["Alpha beta gamma"], "box": (3.6, 3.0, 8, 1)})],
            "transition": {"effect": "morph by word"},
        },
        {
            "shapes": [("Label", "text", {"text": ["Gamma alpha"], "box": (0.6, 5.6, 8, 1)})],
            "transition": {"effect": "morph by char"},
        },
    ],
    # Text boxes that grow to fit their text (spAutoFit), set in a font no
    # machine has, so every renderer measures them in its own fallback font
    # and draws the box at its own size, not the file's.
    "autofit": [
        {
            "shapes": [("Grows", "text", {"text": LONG, "box": (0.6, 0.8, 7.5, 1.0), "autofit": True,
                                          "font": MISSING_FONT, "size": 24})],
            "fx": [("Grows", "fade", "click", {"level": "first"})],
        },
        {
            "shapes": [("Heading", "text", {"text": ["A heading long enough to wrap onto a second line in any font"],
                                            "box": (0.6, 0.4, 6.0, 0.6), "autofit": True,
                                            "font": MISSING_FONT, "size": 40}),
                       ("Under", "rect", {"box": (0.6, 4.6, 3.0, 1.6)})],
            "fx": [("Heading", "fade", "click", {}), ("Under", "fade", "click", {})],
        },
    ],
    # Emphasis that holds after its click (README R24-R31): sizes and turns
    # that compound, opacity, colour on solid, gradient and picture fills,
    # lines and text, a group, an effect that plays back (and must not hold),
    # and held values through an exit and a re-entrance.
    "emphasis": [
        {
            "shapes": [("GrowTwice", "rect", {}), ("GrowShrink", "rect", {}), ("Spin90", "rect", {}),
                       ("Tilted", "rect", {"rot": 30}), ("Pulse", "rect", {}), ("Group", "group", {})],
            "fx": [
                ("GrowTwice", "grow shrink", "click", {}),
                ("GrowTwice", "grow shrink", "click", {}),
                ("GrowShrink", "grow shrink", "click", {}),
                ("GrowShrink", "grow shrink", "click", {"size": 50}),
                ("Spin90", "spin", "click", {"amount": 90}),
                ("Tilted", "spin", "click", {"amount": 90}),
                ("Pulse", "grow shrink", "click", {"autorev": True}),
                ("Group", "grow shrink", "click", {}),
            ],
        },
        {
            "shapes": [("FillSolid", "rect", {}), ("FillGradient", "rect", {"fill": "gradient"}),
                       ("FillPicture", "rect", {"fill": "picture"}), ("LineColor", "rect", {"line": 6}),
                       ("FontBox", "text", {"text": THREE}), ("FontParagraphs", "text", {"text": THREE})],
            "fx": [
                ("FillSolid", "change fill color", "click", {}),
                ("FillGradient", "change fill color", "click", {}),
                ("FillPicture", "change fill color", "click", {}),
                ("LineColor", "change line color", "click", {}),
                ("FontBox", "change font color", "click", {}),
                ("FontParagraphs", "change font color", "click", {"level": "first"}),
            ],
        },
        {
            "shapes": [("Darken", "rect", {}), ("Lighten", "rect", {}), ("Desaturate", "rect", {}),
                       ("Complementary", "rect", {}), ("DarkenGradient", "rect", {"fill": "gradient"}),
                       ("Transparency", "rect", {})],
            "fx": [
                ("Darken", "darken", "click", {}),
                ("Lighten", "lighten", "click", {}),
                ("Desaturate", "desaturate", "click", {}),
                ("Complementary", "complementary color", "click", {}),
                ("DarkenGradient", "darken", "click", {}),
                ("Transparency", "transparency", "click", {}),
            ],
        },
        {
            "shapes": [("Cycle", "rect", {}), ("Boomerang", "rect", {"rot": 30})],
            "fx": [
                ("Cycle", "grow shrink", "click", {}),
                ("Cycle", "spin", "with", {"amount": 90}),
                ("Cycle", "fade", "click", {"exit": True}),
                ("Cycle", "fade", "click", {}),
                ("Boomerang", "boomerang", "click", {}),
            ],
        },
    ],
    # Which change wins when two land on one text box, a paragraph and the
    # whole box (font colour, transparency, size), in both orders; and a
    # second path written to start where the first ended, as PowerPoint's
    # own UI chains them (README R18, R30).
    "order": [
        {
            "shapes": [("ParaThenBox", "text", {"text": ["First", "Second"]}),
                       ("BoxThenPara", "text", {"text": ["First", "Second"]})],
            "fx": [
                ("ParaThenBox", "change font color", "click", {"level": "first", "color": (255, 0, 0), "dur": 0.5}),
                ("ParaThenBox", "change font color", "click", {"color": (0, 0, 255), "dur": 0.5}),
                ("BoxThenPara", "change font color", "click", {"color": (0, 0, 255), "dur": 0.5}),
                ("BoxThenPara", "change font color", "click", {"level": "first", "color": (255, 0, 0), "dur": 0.5}),
            ],
        },
        {
            "shapes": [("FadeParaThenBox", "rect", {"text": ["First", "Second"]}),
                       ("FadeBoxThenPara", "rect", {"text": ["First", "Second"]}),
                       ("GrowParaThenBox", "rect", {"text": ["First", "Second"]})],
            "fx": [
                ("FadeParaThenBox", "transparency", "click", {"level": "first"}),
                ("FadeParaThenBox", "transparency", "click", {}),
                ("FadeBoxThenPara", "transparency", "click", {}),
                ("FadeBoxThenPara", "transparency", "click", {"level": "first"}),
                ("GrowParaThenBox", "grow shrink", "click", {"level": "first", "dur": 0.5}),
                ("GrowParaThenBox", "grow shrink", "click", {"dur": 0.5}),
            ],
        },
        {
            "shapes": row(["Chained", "Restart"]),
            "fx": [
                ("Chained", "right path", "click", {"path": "M 0 0 L 0.25 0 E"}),
                ("Chained", "down path", "click", {"path": "M 0.25 0 L 0.25 0.25 E"}),
                ("Restart", "right path", "click", {"path": "M 0 0 L 0.25 0 E"}),
                ("Restart", "down path", "click", {"path": "M 0 0 L 0 0.25 E"}),
            ],
        },
    ],
    # Every pattern filter PowerPoint's scripting offers, in and out, two
    # seconds each so its film shows the pattern growing; and spins on
    # shapes with and without shadow and outline, and on a picture, to find
    # what PowerPoint turns them about.
    "filters": [
        {
            "shapes": row(["Dissolve", "Checkerboard", "RandomBars", "Strips", "Wedge"]),
            "fx": [
                ("Dissolve", "dissolve", "click", {"dur": 2.0}),
                ("Checkerboard", "checkerboard", "click", {"dur": 2.0}),
                ("RandomBars", "random bars", "click", {"dur": 2.0}),
                ("Strips", "strips", "click", {"dur": 2.0}),
                ("Wedge", "wedge", "click", {"dur": 2.0}),
            ],
        },
        {
            "shapes": row(["CircleIn", "CircleOut", "DiamondIn", "DiamondOut", "PlusIn", "PlusOut"]),
            "fx": [
                ("CircleIn", "circle", "click", {"dur": 2.0, "dir": "inward"}),
                ("CircleOut", "circle", "click", {"dur": 2.0, "dir": "out"}),
                ("DiamondIn", "diamond", "click", {"dur": 2.0, "dir": "inward"}),
                ("DiamondOut", "diamond", "click", {"dur": 2.0, "dir": "out"}),
                ("PlusIn", "plus", "click", {"dur": 2.0, "dir": "inward"}),
                ("PlusOut", "plus", "click", {"dur": 2.0, "dir": "out"}),
            ],
        },
        {
            "shapes": row(["DissolveOut", "CheckerboardOut", "RandomBarsOut", "StripsOut", "WedgeOut"]),
            "fx": [
                ("DissolveOut", "dissolve", "click", {"dur": 2.0, "exit": True}),
                ("CheckerboardOut", "checkerboard", "click", {"dur": 2.0, "exit": True}),
                ("RandomBarsOut", "random bars", "click", {"dur": 2.0, "exit": True}),
                ("StripsOut", "strips", "click", {"dur": 2.0, "exit": True}),
                ("WedgeOut", "wedge", "click", {"dur": 2.0, "exit": True}),
            ],
        },
        {
            "shapes": [("Plain", "rect", {"shadow": False, "noline": True}), ("Shadow", "rect", {"noline": True}),
                       ("Outline", "rect", {"shadow": False, "line": 12}), ("Both", "rect", {"line": 12}),
                       ("Picture", "picture", {})],
            "fx": [
                ("Plain", "spin", "click", {"amount": 90}),
                ("Shadow", "spin", "click", {"amount": 90}),
                ("Outline", "spin", "click", {"amount": 90}),
                ("Both", "spin", "click", {"amount": 90}),
                ("Picture", "spin", "click", {"amount": 90}),
            ],
        },
    ],
    # What a colour effect holds when its "to" is a theme colour with
    # modifiers, on a fill, a line and text (README R33), beside an RGB
    # colour with the same kind of modifier and a plain theme colour.
    # PowerPoint's scripting sets only RGB, so each "to" is written into
    # its save and saved again by PowerPoint (make's rewrite step).
    "colours": [
        {
            "shapes": row(["FillTint", "FillShade", "FillLum", "FillLum75", "FillRgbShade", "FillPlain"]),
            "fx": [
                ("FillTint", "change fill color", "click", {"dur": 1.0, "to": ACCENT2 % '<a:tint val="40000"/>'}),
                ("FillShade", "change fill color", "with", {"dur": 1.0, "to": ACCENT2 % '<a:shade val="50000"/>'}),
                ("FillLum", "change fill color", "with",
                 {"dur": 1.0, "to": ACCENT2 % '<a:lumMod val="60000"/><a:lumOff val="40000"/>'}),
                ("FillLum75", "change fill color", "with", {"dur": 1.0, "to": ACCENT2 % '<a:lumMod val="75000"/>'}),
                ("FillRgbShade", "change fill color", "with",
                 {"dur": 1.0, "to": '<a:srgbClr val="00A000"><a:shade val="50000"/></a:srgbClr>'}),
                ("FillPlain", "change fill color", "with", {"dur": 1.0, "to": '<a:schemeClr val="accent3"/>'}),
            ],
        },
        {
            "shapes": [(n, "rect", {"line": 24}) for n in ["LineTint", "LineShade", "LineLum", "LineRgbShade"]]
            + [(n, "text", {"text": ["Colour"], "size": 72}) for n in ["FontTint", "FontShade", "FontLum", "FontRgbShade"]],
            "fx": [
                ("LineTint", "change line color", "click", {"dur": 1.0, "to": ACCENT2 % '<a:tint val="40000"/>'}),
                ("LineShade", "change line color", "with", {"dur": 1.0, "to": ACCENT2 % '<a:shade val="50000"/>'}),
                ("LineLum", "change line color", "with",
                 {"dur": 1.0, "to": ACCENT2 % '<a:lumMod val="60000"/><a:lumOff val="40000"/>'}),
                ("LineRgbShade", "change line color", "with",
                 {"dur": 1.0, "to": '<a:srgbClr val="00A000"><a:shade val="50000"/></a:srgbClr>'}),
                ("FontTint", "change font color", "with", {"dur": 1.0, "to": ACCENT2 % '<a:tint val="40000"/>'}),
                ("FontShade", "change font color", "with", {"dur": 1.0, "to": ACCENT2 % '<a:shade val="50000"/>'}),
                ("FontLum", "change font color", "with",
                 {"dur": 1.0, "to": ACCENT2 % '<a:lumMod val="60000"/><a:lumOff val="40000"/>'}),
                ("FontRgbShade", "change font color", "with",
                 {"dur": 1.0, "to": '<a:srgbClr val="00A000"><a:shade val="50000"/></a:srgbClr>'}),
            ],
        },
    ],
    # Exits to each side and of every filter, and the effect options
    # PowerPoint's scripting can set (its "direction", and "amount" for a
    # wheel's spokes), as entrances and exits, so a writer can record each
    # as PowerPoint saves it. Blinds' vertical option is not settable by
    # the scripting (it accepts "set direction ... to vertical" and still
    # saves horizontal): no slide here has it. The corpus deck
    # blinds-vertical.pptx has it and is NOT made by this script: python-pptx
    # laid out its two named rectangles (BlindsVertical, BlindsOutVertical)
    # and a person set Blinds > Effect Options > Vertical by hand in
    # PowerPoint for Mac's Animation Pane, as an entrance and as an exit.
    "exits-options": [
        {
            "shapes": row(["FlyOutTop", "FlyOutRight", "FlyOutBottom", "WipeOutRight", "WipeOutBottom", "WipeOutLeft"]),
            "fx": [
                ("FlyOutTop", "fly", "click", {"exit": True, "dir": "up"}),
                ("FlyOutRight", "fly", "click", {"exit": True, "dir": "right"}),
                ("FlyOutBottom", "fly", "click", {"exit": True, "dir": "down"}),
                ("WipeOutRight", "wipe", "click", {"exit": True, "dir": "right"}),
                ("WipeOutBottom", "wipe", "click", {"exit": True, "dir": "down"}),
                ("WipeOutLeft", "wipe", "click", {"exit": True, "dir": "left"}),
            ],
        },
        {
            "shapes": row(["FloatOut", "SplitOut", "WheelOut", "CircleOut", "BoxOut", "BlindsOut"]),
            "fx": [
                ("FloatOut", "ascend", "click", {"exit": True}),
                ("SplitOut", "split", "click", {"exit": True}),
                ("WheelOut", "wheel", "click", {"exit": True}),
                ("CircleOut", "circle", "click", {"exit": True}),
                ("BoxOut", "box", "click", {"exit": True}),
                ("BlindsOut", "blinds", "click", {"exit": True}),
            ],
        },
        {
            "shapes": row(["SplitOutHorizontalIn", "SplitOutHorizontalOut", "SplitOutVerticalOut",
                           "CircleOutOut", "BoxOutOut", "ZoomOutSlideCenter"]),
            "fx": [
                ("SplitOutHorizontalIn", "split", "click", {"exit": True, "dir": "horizontal in"}),
                ("SplitOutHorizontalOut", "split", "click", {"exit": True, "dir": "horizontal out"}),
                ("SplitOutVerticalOut", "split", "click", {"exit": True, "dir": "vertical out"}),
                ("CircleOutOut", "circle", "click", {"exit": True, "dir": "out"}),
                ("BoxOutOut", "box", "click", {"exit": True, "dir": "out"}),
                ("ZoomOutSlideCenter", "zoom", "click", {"exit": True, "dir": "out center"}),
            ],
        },
        {
            "shapes": row(["SplitHorizontalIn", "SplitHorizontalOut", "SplitVerticalOut", "BoxOut", "ZoomSlideCenter"]),
            "fx": [
                ("SplitHorizontalIn", "split", "click", {"dir": "horizontal in"}),
                ("SplitHorizontalOut", "split", "click", {"dir": "horizontal out"}),
                ("SplitVerticalOut", "split", "click", {"dir": "vertical out"}),
                ("BoxOut", "box", "click", {"dir": "out"}),
                ("ZoomSlideCenter", "zoom", "click", {"dir": "in center"}),
            ],
        },
        {
            "shapes": row(["Wheel2", "Wheel3", "Wheel4", "Wheel8", "WheelOut2", "WheelOut3", "WheelOut4", "WheelOut8"]),
            "fx": [
                ("Wheel2", "wheel", "click", {"amount": 2}),
                ("Wheel3", "wheel", "click", {"amount": 3}),
                ("Wheel4", "wheel", "click", {"amount": 4}),
                ("Wheel8", "wheel", "click", {"amount": 8}),
                ("WheelOut2", "wheel", "click", {"exit": True, "amount": 2}),
                ("WheelOut3", "wheel", "click", {"exit": True, "amount": 3}),
                ("WheelOut4", "wheel", "click", {"exit": True, "amount": 4}),
                ("WheelOut8", "wheel", "click", {"exit": True, "amount": 8}),
            ],
        },
    ],
    # The motion path presets beyond `paths`: lines left and up, the other
    # diagonal, arcs, turns and a loop, as PowerPoint's scripting names them.
    "paths-more": [
        {
            "shapes": row(["Left", "Up", "DiagonalUpRight", "ArcDown", "ArcLeft", "ArcRight"]),
            "fx": [
                ("Left", "left path", "click", {}),
                ("Up", "up path", "click", {}),
                ("DiagonalUpRight", "diagonal up right path", "click", {}),
                ("ArcDown", "arc down path", "click", {}),
                ("ArcLeft", "arc left path", "click", {}),
                ("ArcRight", "arc right path", "click", {}),
            ],
        },
        {
            "shapes": row(["TurnRight", "TurnUp", "TurnDown", "TurnUpRight", "LoopDeLoop"]),
            "fx": [
                ("TurnRight", "turn right path", "click", {}),
                ("TurnUp", "turn up path", "click", {}),
                ("TurnDown", "turn down path", "click", {}),
                ("TurnUpRight", "turn up right path", "click", {}),
                ("LoopDeLoop", "loop de loop path", "click", {}),
            ],
        },
    ],
    # No animation, and saved by PowerPoint: what happens to the ids python-pptx
    # wrote (see agent-written-raw.pptx, the same deck before PowerPoint).
    "agent-written": [
        {"shapes": [("Title 1", "text", {"text": ["Written by a script"], "box": (0.6, 0.4, 12, 1)}),
                    ("Body", "text", {"text": THREE, "box": (0.6, 1.8, 12, 4)})]},
        {"shapes": row(["Same", "Same", "Other"])},
    ],
}

# Morph pairs (README R34): each experiment is a slide pair, the first
# shown by a cut, the second by Morph, both advancing after a second so the
# deck's film plays them all. Flat shapes (solid fill, no outline, no
# shadow, words only where given) on the lanes PowerPoint's study films
# used: each pair repeats an experiment of the film study decks v5-m2 to
# v5-m6 (named in the comments), so its film can be compared with theirs.
RED, GREEN, BLUE = (200, 40, 40), (40, 150, 60), (40, 80, 200)


def at(x, k, w=1.0, h=0.6):
    """A box on lane k (0 at the top, 1 in apart) at x inches."""
    return (x, 0.35 + k * 1.0, w, h)


def flat(name, kind, box, fill=RED, **o):
    return (name, kind, dict(o, box=box, fill=fill, flat=True))


def morph_pair(a, b, hidden_between=False):
    out = [{"shapes": a, "transition": {"effect": "cut", "advance": 1.0}}]
    if hidden_between:
        out.append({"shapes": [flat("Hidden", "rect", (5, 3, 3, 1.5), (200, 140, 20))], "hidden": True})
    out.append({"shapes": b, "transition": {"effect": "morph by object", "dur": 2.0, "advance": 1.0}})
    return out


L, NEAR, R = 0.5, 3.0, 11.8

DECKS["morph-pairs"] = (
    # Names: the same name on another type does not pair (v5-m2 E1 Delta); `!!` pairs across
    # types (E1 !!Echo); a `!!` shape pairs with nothing else, beside a plain shape of its look
    # that pairs (v5-m6 2).
    morph_pair([flat("Delta", "rect", at(L, 0), GREEN), flat("!!Echo", "rect", at(L, 1), BLUE),
                flat("!!Solo", "rect", at(L, 2)), flat("Plain", "rect", at(L, 4))],
               [flat("Delta", "oval", at(R, 0), GREEN), flat("!!Echo", "oval", at(R, 1), BLUE),
                flat("Plain2", "rect", at(R, 2)), flat("!!Other", "rect", at(R, 4))])
    # Words: the same words under other names pair (v5-m2 E4 T); other words do not, under one
    # name either (E4 U, v5-m4 Z9 Tx); `!!` pairs across words (v5-m5 D); a text box pairs with
    # a filled rectangle of its words (v5-m4 Z16); no words never pairs with words (v5-m5 N).
    + morph_pair([flat("T1", "text", at(L, 0, 2.2, 0.7), text="Foxtrot"), flat("Tx", "text", at(L, 2, 2.2, 0.7), text="Golf"),
                  flat("!!T", "text", at(L, 3, 3, 0.7), text="Alpha"), flat("m1", "text", at(L, 4, 2.2, 0.7), text="Mike"),
                  flat("n1", "rect", at(L, 5))],
                 [flat("T2", "text", at(10.5, 0, 2.2, 0.7), text="Foxtrot"), flat("Tx", "text", at(10.5, 2, 2.2, 0.7), text="Hotel"),
                  flat("!!T", "text", at(8.0, 3, 4, 0.7), text="Alpha beta"), flat("m2", "rect", at(10.5, 4, 2.2, 0.7), text="Mike"),
                  flat("n2", "rect", at(R, 5), text="X")])
    # Objects: a picture of another image does not pair, nearer or not (v5-m5 F), the same image
    # under another name does (v5-m6 10); a group of other members does not (v5-m6 3), one of
    # the same members far away does (v5-m3 pair 2); tables pair whatever their cells say
    # (v5-m6 3), lines pair (v5-m5 G).
    + morph_pair([flat("p1", "picture", (0.5, 0.3, 1.2, 1.2)), flat("p2", "picture2", (0.5, 1.8, 1.2, 1.2)),
                  flat("g1", "group", (0.5, 3.3, 1.6, 0.8)), flat("tb1", "table", (0.5, 4.5, 3, 1.2)),
                  flat("l1", "line", (0.5, 6.2, 1.5, 0.6))],
                 [flat("p3", "picture", (10.5, 1.8, 1.2, 1.2)), flat("g2", "group2", (3.0, 3.3, 1.6, 0.8)),
                  flat("g4", "group", (10.5, 3.3, 1.6, 0.8)), flat("tb2", "table2", (9.5, 4.5, 3, 1.2)),
                  flat("l2", "line", (10.5, 6.2, 1.5, 0.6))])
    # Look before nearness: the exact fill far beats a slightly other red near (v5-m5 C), the
    # same text colour far beats another near (v5-m6 7), the same outline far beats another near
    # (v5-m5 O); a turn (v5-m6 8) and a size (v5-m4 Z13) are not look, so the nearer wins.
    + morph_pair([flat("a", "rect", at(L, 0)), flat("q1", "text", at(L, 1, 2.5, 0.7), text="Quebec", color=RED),
                  flat("O1", "rect", at(L, 2), text="O", line=(0, 0, 0)), flat("T1", "rect", at(L, 3), text="T"),
                  flat("o1", "oval", at(L, 4))],
                 [flat("c", "rect", at(NEAR, 0), (190, 40, 40)), flat("d", "rect", at(R, 0)),
                  flat("q2", "text", at(NEAR, 1, 2.5, 0.7), text="Quebec", color=BLUE),
                  flat("q3", "text", at(10.3, 1, 2.5, 0.7), text="Quebec", color=RED),
                  flat("O2", "rect", at(NEAR, 2), text="O", line=(0, 160, 0)), flat("O3", "rect", at(R, 2), text="O", line=(0, 0, 0)),
                  flat("T2", "rect", at(NEAR, 3), text="T", rot=45), flat("T3", "rect", at(R, 3), text="T"),
                  flat("o2", "oval", (NEAR, 4.35, 3.0, 1.8)), flat("o3", "oval", at(R, 4))])
    # The best overall assignment: a=1, b=5 go to c=4, d=8 in parallel, not greedily (v5-m4 Z4);
    # the least total squared distance, not the least total distance: A to D and B to C (6 and
    # 6.5 in) beat A to C and B to D (1 and 10 in) (v5-m6 1).
    + morph_pair([flat("a", "rect", at(1.0, 2)), flat("b", "rect", at(5.0, 2)),
                  flat("A", "oval", (4.0, 0.5, 1.0, 0.6)), flat("B", "oval", (1.725, 6.11, 1.0, 0.6))],
                 [flat("c", "rect", at(4.0, 2)), flat("d", "rect", at(8.0, 2)),
                  flat("C", "oval", (5.0, 0.5, 1.0, 0.6)), flat("D", "oval", (10.0, 0.5, 1.0, 0.6))])
    # Ties go to the shape drawn first: one source, two targets as far, the lower drawn first
    # (v5-m4 Y2); two sources, one target as far, the lower drawn first (v5-m5 I2).
    + morph_pair([flat("a", "rect", at(L, 2)), flat("ob", "oval", at(L, 6)), flat("oa", "oval", at(L, 4))],
                 [flat("d", "rect", at(R, 3)), flat("c", "rect", at(R, 1)), flat("oc", "oval", at(R, 5))])
    # A hidden slide between is skipped: Morph compares with the slide shown before (v5-m2's
    # last pair). Nearness is of centres: Y, whose centre is nearer, beats X, whose corner is
    # (v5-m5 L). A shape id decides nothing: a nearer shape beats one of the same id far away
    # (v5-m4 Z8).
    + morph_pair([flat("a", "round", (1.0, 3.0, 1.0, 0.6)), flat("oa", "oval", at(L, 0), id=50)],
                 [flat("X", "round", (1.5, 3.0, 8.0, 3.0)), flat("Y", "round", (3.5, 1.0, 1.0, 0.6)),
                  flat("oc", "oval", at(NEAR, 0)), flat("od", "oval", at(R, 6), id=50)],
                 hidden_between=True)
)

# The transition kinds R14 names beyond the `transitions` deck, as PowerPoint's
# scripting writes them: a diagonal cover and uncover, the four splits (`orient`,
# `dir`), cut through black, random bars, box in and out (`p:zoom`), and reveal,
# a `p14:` transition that must read as `other`.
DECKS["transition-kinds"] = [{"shapes": row(["One"])}] + [
    {"shapes": row([name]), "transition": {"effect": effect, "dur": 1.0}}
    for name, effect in [("CoverRightDown", "cover right down"), ("UncoverLeftUp", "uncover left up"),
                         ("SplitHorizontalIn", "split horizontal in"), ("SplitHorizontalOut", "split horizontal out"),
                         ("SplitVerticalIn", "split vertical in"), ("SplitVerticalOut", "split vertical out"),
                         ("CutBlack", "cut black"), ("RandomBarsVertical", "random bars vertical"),
                         ("BoxIn", "box in"), ("BoxOut", "box out"),
                         ("RevealRight", "reveal smooth right"), ("RevealBlackLeft", "reveal black left")]
]

# --- step 1: the base deck ---------------------------------------------------


def picture_file():
    from PIL import Image, ImageDraw

    path = os.path.join(tempfile.gettempdir(), "pptx-corpus-picture.png")
    img = Image.new("RGB", (300, 220), (214, 228, 240))
    d = ImageDraw.Draw(img)
    d.ellipse((90, 50, 210, 170), fill=(156, 74, 48))
    img.save(path)
    return path


def picture_fill(slide, sh):
    """Fill an autoshape with a picture (python-pptx has no API for it)."""
    from pptx.oxml.ns import qn
    from lxml import etree

    _, rid = slide.part.get_or_add_image_part(picture_file())
    sp_pr = sh._element.spPr
    for tag in ("a:solidFill", "a:gradFill", "a:noFill", "a:blipFill", "a:pattFill"):
        for el in sp_pr.findall(qn(tag)):
            sp_pr.remove(el)
    blip = etree.SubElement(sp_pr, qn("a:blipFill"))
    etree.SubElement(blip, qn("a:blip")).set(qn("r:embed"), rid)
    etree.SubElement(etree.SubElement(blip, qn("a:stretch")), qn("a:fillRect"))
    # A fill goes right after the geometry, before any line.
    geom = sp_pr.find(qn("a:prstGeom"))
    if geom is not None:
        geom.addnext(blip)


def second_picture_file():
    from PIL import Image

    path = os.path.join(tempfile.gettempdir(), "pptx-corpus-picture2.png")
    Image.new("RGB", (64, 64), (150, 30, 120)).save(path)
    return path


def add_flat_shape(slide, name, kind, o):
    """A Morph pairs shape: as the film study decks drew theirs."""
    from pptx.dml.color import RGBColor

    x, y, w, h = (Inches(v) for v in o["box"])
    shapes = slide.shapes
    if kind in ("rect", "oval", "round"):
        sh = shapes.add_shape({"rect": MSO_SHAPE.RECTANGLE, "oval": MSO_SHAPE.OVAL, "round": MSO_SHAPE.ROUNDED_RECTANGLE}[kind], x, y, w, h)
        sh.fill.solid()
        sh.fill.fore_color.rgb = RGBColor(*o["fill"])
        sh.line.fill.background()
        sh.shadow.inherit = False
        if "line" in o:
            sh.line.fill.solid()
            sh.line.color.rgb = RGBColor(*o["line"])
            sh.line.width = Pt(6)
        if "text" in o:
            sh.text_frame.text = o["text"]
            run = sh.text_frame.paragraphs[0].runs[0]
            run.font.size = Pt(18)
            run.font.color.rgb = RGBColor(255, 255, 255)
    elif kind == "text":
        sh = shapes.add_textbox(x, y, w, h)
        sh.text_frame.word_wrap = True
        sh.text_frame.text = o["text"]
        run = sh.text_frame.paragraphs[0].runs[0]
        run.font.size = Pt(28)
        run.font.color.rgb = RGBColor(*o.get("color", (0, 0, 0)))
    elif kind in ("picture", "picture2"):
        sh = shapes.add_picture(picture_file() if kind == "picture" else second_picture_file(), x, y, w, h)
    elif kind in ("table", "table2"):
        sh = shapes.add_table(2, 2, x, y, w, h)
        sh.table.cell(0, 0).text = "one" if kind == "table" else "two"
    elif kind in ("group", "group2"):
        sh = shapes.add_group_shape()
        a = sh.shapes.add_shape(MSO_SHAPE.RECTANGLE if kind == "group" else MSO_SHAPE.OVAL, x, y, w // 2, h)
        b = sh.shapes.add_shape(MSO_SHAPE.OVAL, x + w // 2, y, w // 2, h)
        for c, col in ((a, (60, 60, 160)), (b, (160, 60, 60))):
            c.fill.solid()
            c.fill.fore_color.rgb = RGBColor(*col)
            c.line.fill.background()
            c.shadow.inherit = False
        a.name, b.name = name + " left", name + " right"
    elif kind == "line":
        sh = shapes.add_connector(MSO_CONNECTOR.STRAIGHT, x, y, x + w, y + h)
        sh.line.width = Pt(6)
        sh.line.color.rgb = RGBColor(*o["fill"])
    else:
        raise ValueError(kind)
    sh.name = name
    if "rot" in o:
        sh.rotation = o["rot"]
    if "id" in o:
        sh._element.xpath(".//p:cNvPr")[0].set("id", str(o["id"]))
    return sh


def add_shape(slide, name, kind, opts, box):
    if opts.get("flat"):
        return add_flat_shape(slide, name, kind, opts)
    x, y, w, h = (Inches(v) for v in opts.get("box", box))
    shapes = slide.shapes
    if kind in ("rect", "oval"):
        sh = shapes.add_shape(MSO_SHAPE.RECTANGLE if kind == "rect" else MSO_SHAPE.OVAL, x, y, w, h)
        text = opts.get("text", [name])
        sh.text_frame.text = text[0]
        for t in text[1:]:
            sh.text_frame.add_paragraph().text = t
    elif kind == "text":
        sh = shapes.add_textbox(x, y, w, h)
        tf = sh.text_frame
        tf.word_wrap = True
        if opts.get("autofit"):
            tf.auto_size = MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT
        for i, item in enumerate(opts.get("text", [name])):
            level, text = item if isinstance(item, tuple) else (0, item)
            p = tf.paragraphs[0] if i == 0 else tf.add_paragraph()
            p.text = text
            p.level = level
            p.runs[0].font.size = Pt(opts.get("size", 28) - 4 * level)
            if "font" in opts:
                p.runs[0].font.name = opts["font"]
    elif kind == "table":
        sh = shapes.add_table(2, 3, x, y, w, h)
        for r in range(2):
            for c in range(3):
                sh.table.cell(r, c).text = f"r{r + 1}c{c + 1}"
    elif kind == "chart":
        data = CategoryChartData()
        data.categories = ["A", "B", "C"]
        data.add_series("First", (3, 5, 2))
        data.add_series("Second", (4, 1, 6))
        sh = shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, x, y, w, h, data)
    elif kind == "picture":
        sh = shapes.add_picture(picture_file(), x, y, w, h)
    elif kind == "group":
        sh = shapes.add_group_shape()
        a = sh.shapes.add_shape(MSO_SHAPE.RECTANGLE, x, y, w // 2, h)
        b = sh.shapes.add_shape(MSO_SHAPE.OVAL, x + w // 2, y, w // 2, h)
        a.name, b.name = f"{name} left", f"{name} right"
    elif kind == "line":
        sh = shapes.add_connector(MSO_CONNECTOR.STRAIGHT, x, y, x + w, y + h)
    else:
        raise ValueError(kind)
    sh.name = name
    if opts.get("fill") == "gradient":
        sh.fill.gradient()
        sh.fill.gradient_angle = 90
    elif opts.get("fill") == "picture":
        picture_fill(slide, sh)
    if "line" in opts:
        sh.line.width = Pt(opts["line"])
    if opts.get("noline"):
        sh.line.fill.background()
    if opts.get("shadow") is False:
        sh.shadow.inherit = False
    if "rot" in opts:
        sh.rotation = opts["rot"]
    return sh


def base_deck(slides, path):
    prs = Presentation()
    prs.slide_width, prs.slide_height = Inches(13.333), Inches(7.5)
    blank = prs.slide_layouts[6]
    for spec in slides:
        slide = prs.slides.add_slide(blank)
        shapes = spec.get("shapes", [])
        for i, (name, kind, opts) in enumerate(shapes):
            add_shape(slide, name, kind, opts, grid(i, len(shapes)))
        if spec.get("hidden"):
            slide._element.set("show", "0")
    prs.save(path)


# --- step 2: PowerPoint adds the motion ---------------------------------------

TRIGGER = {"click": "on page click", "with": "with previous", "after": "after previous"}
LEVEL = {"first": "text by first level", "second": "text by second level", "all": "text by all levels"}


def q(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def attempt(lines, what, body):
    """One statement PowerPoint may refuse: noted, not fatal."""
    lines.append("\t\ttry")
    lines.extend("\t\t\t" + b for b in body)
    lines.append("\t\ton error msg")
    lines.append(f"\t\t\tset end of problems to {q(what)} & \": \" & msg")
    lines.append("\t\tend try")


def script(name, slides):
    L = [
        "set problems to {}",
        'tell application "Microsoft PowerPoint"',
        f"\tset pres to presentation {q(name + '.pptx')}",
    ]
    for i, spec in enumerate(slides, 1):
        L.append(f"\tset s to slide {i} of pres")
        # By position: PowerPoint's "add effect" refuses a shape found by a
        # name filter, and shapes are numbered in the order they were added.
        order = [n for n, _, _ in spec.get("shapes", [])]

        def sh(n):
            return f"shape {order.index(n) + 1} of s"

        if spec.get("fx"):
            L.append("\tset seq to main sequence of timeline of s")
        for j, (shape, effect, trigger, o) in enumerate(spec.get("fx", []), 1):
            what = f"slide {i} effect {j} ({effect} on {shape})"
            add = f"set fx to add effect seq for ({sh(shape)}) fx animation type {effect}"
            if "level" in o:
                add += f" level {LEVEL[o['level']]}"
            add += f" trigger {TRIGGER[trigger]}"
            body = ["set n0 to count of effects of seq", add]
            attempt(L, what, body)
            if o.get("exit"):
                attempt(L, what + " exit", ["set exit animation of fx to true"])
            if "dir" in o:
                attempt(L, what + " direction", [f"set direction of effect parameters of fx to {o['dir']}"])
            if "dur" in o:
                attempt(L, what + " duration", ["repeat with k from n0 + 1 to count of effects of seq",
                                                 f"\tset duration of timing of effect k of seq to {o['dur']}", "end repeat"])
            if "color" in o:
                r, g, b = o["color"]
                attempt(L, what + " color", ["repeat with k from n0 + 1 to count of effects of seq",
                                             # By index: iterating the behaviours by reference crashes PowerPoint 16.115.
                                             "\trepeat with m from 1 to count of animation behaviors of effect k of seq",
                                             "\t\tset bh to animation behavior m of effect k of seq",
                                             "\t\tif (animation behavior type of bh) is animation type color then",
                                             f"\t\t\tset to_color of colors effect of bh to {{{r}, {g}, {b}}}",
                                             "\t\tend if", "\tend repeat", "end repeat"])
            if "path" in o:
                attempt(L, what + " path", [f"set path of motion effect of animation behavior 1 of fx to {q(o['path'])}"])
            if "amount" in o:
                attempt(L, what + " amount", [f"set amount of effect parameters of fx to {o['amount']}"])
            if "size" in o:
                attempt(L, what + " size", [f"set size2 of effect parameters of fx to {o['size']}"])
            if o.get("autorev"):
                attempt(L, what + " autorev", ["set autoreverse of timing of fx to true"])
        for j, (button, shape, effect) in enumerate(spec.get("interactive", []), 1):
            attempt(L, f"slide {i} interactive {j}", [
                "set iseq to add sequence (timeline of s)",
                f"set fx to add effect iseq for ({sh(shape)}) fx animation type {effect} trigger on shape click",
            ])
        t = spec.get("transition")
        if t:
            what = f"slide {i} transition {t['effect']}"
            attempt(L, what, [f"set entry effect of slide show transition of s to entry effect {t['effect']}"])
            if "dur" in t:
                attempt(L, what + " duration", [f"set transition duration of slide show transition of s to {t['dur']}"])
            if "advance" in t:
                attempt(L, what + " advance", [
                    "set advance on time of slide show transition of s to true",
                    f"set advance time of slide show transition of s to {t['advance']}",
                ])
    # An unchanged presentation is not written: touch it, so PowerPoint saves
    # its own form of every deck, the ones without animation too.
    L += ["\tset n to name of shape 1 of slide 1 of pres", "\tset name of shape 1 of slide 1 of pres to n"]
    L += ["\tsave pres", "\tclose pres saving no", "end tell",
          "set AppleScript's text item delimiters to linefeed", "return problems as text"]
    return "\n".join(L) + "\n"


def osa(text, timeout=120):
    return subprocess.run(["osascript", "-e", text], capture_output=True, text=True, timeout=timeout)


def open_in_powerpoint(path):
    """Open in the background and wait until PowerPoint lists it."""
    name = os.path.basename(path)
    subprocess.run(["open", "-g", "-a", "Microsoft PowerPoint", path], check=True)
    for _ in range(60):
        r = osa(f'tell application "Microsoft PowerPoint" to (name of every presentation) contains {q(name)}', 20)
        if r.stdout.strip() == "true":
            return
        time.sleep(0.5)
    raise RuntimeError(f"PowerPoint did not open {path}")


def make(name):
    slides = DECKS[name]
    os.makedirs(OUT, exist_ok=True)
    path = os.path.join(OUT, name + ".pptx")
    base_deck(slides, path)
    if name == "agent-written":
        # Keep what the script wrote, with a duplicated shape id, to compare.
        raw = os.path.join(OUT, "agent-written-raw.pptx")
        duplicate_an_id(path, raw)
        base_deck(slides, path)
        duplicate_an_id(path, path)
    open_in_powerpoint(path)
    with tempfile.NamedTemporaryFile("w", suffix=".applescript", delete=False) as f:
        f.write(script(name, slides))
    r = subprocess.run(["osascript", f.name], capture_output=True, text=True, timeout=300)
    os.unlink(f.name)
    if r.returncode != 0:
        # Leave nothing of ours open in PowerPoint.
        osa(f'tell application "Microsoft PowerPoint" to close presentation {q(name + ".pptx")} saving no', 30)
        raise RuntimeError(f"{name}: {r.stderr.strip()}")
    problems = [p for p in r.stdout.strip().splitlines() if p]
    if any("to" in o for spec in slides for *_, o in spec.get("fx", [])):
        rewrite_to(path, slides)
        open_in_powerpoint(path)
        r = osa("\n".join([
            'tell application "Microsoft PowerPoint"',
            f"\tset pres to presentation {q(name + '.pptx')}",
            "\tset n to name of shape 1 of slide 1 of pres",
            "\tset name of shape 1 of slide 1 of pres to n",
            "\tsave pres", "\tclose pres saving no", "end tell"]), 120)
        if r.returncode != 0:
            osa(f'tell application "Microsoft PowerPoint" to close presentation {q(name + ".pptx")} saving no', 30)
            raise RuntimeError(f"{name} resave: {r.stderr.strip()}")
        problems += kept_to(path, slides)
    print(f"{name}: {os.path.getsize(path)} bytes, {len(slides)} slides" + (f", {len(problems)} refused" if problems else ""))
    for p in problems:
        print("  refused:", p)


def to_edits(slides):
    """(slide number, shape name, p:to colour) for every effect with a "to"."""
    return [(i, shape, o["to"]) for i, spec in enumerate(slides, 1)
            for shape, _, _, o in spec.get("fx", []) if "to" in o]


def rewrite_to(path, slides):
    """Write each "to" into the p:to of the colour behaviours on its shape."""
    import re
    import shutil
    import zipfile

    edits = to_edits(slides)
    tmp = path + ".tmp"
    with zipfile.ZipFile(path) as zin, zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as zout:
        for item in zin.infolist():
            data = zin.read(item.filename)
            m = re.fullmatch(r"ppt/slides/slide(\d+)\.xml", item.filename)
            if m:
                text = data.decode("utf-8")
                for i, shape, colour in edits:
                    if i != int(m.group(1)):
                        continue
                    spid = re.search(r'<p:cNvPr id="(\d+)" name="' + re.escape(shape) + '"', text).group(1)
                    pat = re.compile(r'(<p:animClr\b(?:(?!</p:animClr>).)*?<p:spTgt spid="' + spid
                                     + r'"(?:(?!</p:animClr>).)*?<p:to>).*?(</p:to>)', re.S)
                    text, k = pat.subn(lambda mm: mm.group(1) + colour + mm.group(2), text)
                    if k == 0:
                        raise RuntimeError(f"{path}: no colour behaviour on {shape}")
                data = text.encode("utf-8")
            zout.writestr(item, data)
    shutil.move(tmp, path)


def kept_to(path, slides):
    """Problems: a "to" PowerPoint's second save did not keep."""
    import zipfile

    with zipfile.ZipFile(path) as z:
        return [f"slide {i} {shape}: PowerPoint did not keep {colour}" for i, shape, colour in to_edits(slides)
                if f"<p:to>{colour}</p:to>" not in z.read(f"ppt/slides/slide{i}.xml").decode("utf-8")]


def duplicate_an_id(src, dst):
    """Give two shapes of slide 2 the same id, as careless generators do."""
    import re
    import shutil
    import zipfile

    tmp = dst + ".tmp"
    with zipfile.ZipFile(src) as zin, zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as zout:
        for item in zin.infolist():
            data = zin.read(item.filename)
            if item.filename == "ppt/slides/slide2.xml":
                text = data.decode("utf-8")
                ids = re.findall(r'<p:cNvPr id="(\d+)"', text)
                if len(ids) >= 3:
                    text = text.replace(f'<p:cNvPr id="{ids[2]}"', f'<p:cNvPr id="{ids[1]}"', 1)
                data = text.encode("utf-8")
            zout.writestr(item, data)
    shutil.move(tmp, dst)


if __name__ == "__main__":
    names = sys.argv[1:] or list(DECKS)
    for n in names:
        make(n)
