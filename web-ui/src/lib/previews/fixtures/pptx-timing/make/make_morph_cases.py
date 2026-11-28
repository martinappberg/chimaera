#!/usr/bin/env python3
"""R34's edges PowerPoint's scripting cannot make, and two R14 elements: python make_morph_cases.py ../cases

A Morph case is two slide parts: `before/<name>.xml`, the slide shown before,
and `<name>.xml`, the slide whose transition is Morph (`before/` keeps the
first out of the cases every reader lists). Each slide's first
comment says what its golden must hold and why.
"""
import os
import sys

OUT = sys.argv[1]
P = "http://schemas.openxmlformats.org/presentationml/2006/main"
STRICT_P = "http://purl.oclc.org/ooxml/presentationml/main"
A = "http://schemas.openxmlformats.org/drawingml/2006/main"
R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
NS = f'xmlns:a="{A}" xmlns:p="{P}" xmlns:r="{R}"'
MORPH = ('<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">'
         '<mc:Choice xmlns:p159="http://schemas.microsoft.com/office/powerpoint/2015/09/main" Requires="p159">'
         '<p:transition spd="slow"><p159:morph option="byObject"/></p:transition></mc:Choice>'
         '<mc:Fallback><p:transition spd="slow"><p:fade/></p:transition></mc:Fallback></mc:AlternateContent>')
EMU = 914400


def xfrm(x, y, w=EMU, h=EMU // 2, raw=None):
    off, ext = raw or (f'x="{x}" y="{y}"', f'cx="{w}" cy="{h}"')
    return f"<a:xfrm><a:off {off}/><a:ext {ext}/></a:xfrm>"


def sp(id, name, x=0, y=0, prst="rect", fill="C82828", body="", w=EMU, h=EMU // 2, raw=None, nv=None):
    nv = nv if nv is not None else f'<p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>'
    geom = f'<a:prstGeom prst="{prst}"><a:avLst/></a:prstGeom>' if prst else ""
    tx = f"<p:txBody><a:bodyPr/><a:lstStyle/>{body}</p:txBody>" if body else ""
    return (f'<p:sp>{nv}<p:spPr>{xfrm(x, y, w, h, raw)}{geom}<a:solidFill><a:srgbClr val="{fill}"/></a:solidFill></p:spPr>{tx}</p:sp>')


def para(*runs):
    return f"<a:p>{''.join(runs)}</a:p>"


def run(t):
    return f'<a:r><a:rPr lang="en-US"/><a:t>{t}</a:t></a:r>'


def grp(id, name, members, x=0, y=0):
    return (f'<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
            f'<p:grpSpPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{EMU}" cy="{EMU}"/><a:chOff x="0" y="0"/><a:chExt cx="{EMU}" cy="{EMU}"/></a:xfrm></p:grpSpPr>'
            f"{''.join(members)}</p:grpSp>")


def slide(comment, shapes, transition="", ns=NS):
    return ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
            f"<!-- {comment} -->\n"
            f'<p:sld {ns}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>'
            f"{''.join(shapes)}</p:spTree></p:cSld>{transition}</p:sld>\n")


def write(name, text):
    os.makedirs(os.path.dirname(os.path.join(OUT, name + ".xml")), exist_ok=True)
    with open(os.path.join(OUT, name + ".xml"), "w", encoding="utf-8", newline="") as f:
        f.write(text)


def pair(name, comment, before, after):
    write("before/" + name, slide(f"The slide shown before cases/{name}.xml.", before))
    write(name, slide(comment, after, MORPH))


IN = EMU
pair("morph-ids",
     "R34 ids: before, only the first shape takes part: '0x1', ' 3' and an 11-digit id are no ids, a second id 2 repeats one, "
     "and a shape without p:cNvPr has none. The shape inside an mc:AlternateContent whose Choice requires p14 is read, the one "
     "whose Choice requires an unknown prefix is read from the Fallback (R13). After: 4 pairs with 2 by look; a 10-digit offset "
     "counts 0, so 5's centre is at x 0.5 in and 5 pairs by look with the Choice's 8 (drawn there) before the Fallback's 9; "
     "4294967295 is a valid id and arrives.",
     [sp(2, "A", 0, 0), sp("0x1", "B", 0, 0), sp(" 3", "C", 0, 0), sp("12345678901", "D", 0, 0), sp(2, "E", 5 * IN, 0),
      sp(0, "", 0, 0, nv="<p:nvSpPr><p:cNvSpPr/><p:nvPr/></p:nvSpPr>"),
      '<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main">'
      f'<mc:Choice Requires="p14">{sp(8, "Choice", 0, 2 * IN, fill="2850C8")}</mc:Choice><mc:Fallback>{sp(18, "NotRead", 0, 2 * IN, fill="2850C8")}</mc:Fallback></mc:AlternateContent>',
      '<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x="urn:x">'
      f'<mc:Choice Requires="x">{sp(19, "NotRead", 0, 4 * IN, fill="2850C8")}</mc:Choice><mc:Fallback>{sp(9, "Fallback", 3 * IN, 2 * IN, fill="2850C8")}</mc:Fallback></mc:AlternateContent>'],
     [sp(4, "A", 6 * IN, 0), sp(5, "Z", raw=('x="1234567890" y="1828800"', f'cx="{EMU}" cy="{EMU // 2}"'), fill="2850C8"),
      sp(4294967295, "Big", 9 * IN, 6 * IN, prst="ellipse")])

pair("morph-words",
     "R34 words: before 2 is runs 'Al' 'pha', a line break, a field '1', then a paragraph 'x' in CDATA after a comment; after 2 "
     "is 'Alpha', a break, '1' and 'x' written plainly ('&#x41;lpha'): the same words, so they pair (by kind: their sources differ). "
     "Before 3's 'Alpha ' keeps its space and pairs with nothing. Before 4 (two empty paragraphs) and after 3 (no text body) "
     "both have no words: they pair. Before 5's words are 'é' as one code point; after 4's are 'e' and a combining accent: "
     "words are compared as written, so they do not pair.",
     [sp(2, "W", 0, 0, body=para(run("Al"), run("pha"), "<a:br/>", '<a:fld id="{1}" type="slidenum"><a:t>1</a:t></a:fld>')
         + para('<a:r><a:t><!-- c --><![CDATA[x]]></a:t></a:r>')),
      sp(3, "W", 0, IN, body=para(run("Alpha ")) + para(run("x"))),
      sp(4, "E", 0, 2 * IN, prst="ellipse", body="<a:p/><a:p><a:endParaRPr/></a:p>"),
      sp(5, "U", 0, 3 * IN, prst="triangle", body=para(run("é")))],
     [sp(2, "X", 6 * IN, 0, body=para(run("&#x41;lpha"), "<a:br/>", run("1")) + para(run("x"))),
      sp(3, "Y", 6 * IN, 2 * IN, prst="ellipse"),
      sp(4, "V", 6 * IN, 3 * IN, prst="triangle", body=para(run("é")))])

# Doubled centres: a source at x -999999999 (ext 0) is at -1999999998; a target at
# 999999999 (ext 0) at 1999999998, dy 0 or 1: squared distances 4e9² and 4e9² + 1,
# which IEEE doubles cannot tell apart.
far = '<a:off x="999999999" y="0"/>'
pair("morph-assign",
     "R34 assignment. Rectangles (one set of 8 a side, matched exactly): six placed alike pair in place; a at 1 in and b at "
     "5 in go to c at 4 in and d at 8 in in parallel (squared total 18 in², not b to c then a to d, 50). Ellipses (9 a side: "
     "nearest first): the same, but past MORPH_CAPS.exact b takes c (1 in) first and a goes to d. Triangles: one source, "
     "three targets as far: the first drawn of them. Diamonds: one source at x -999999999, two targets whose squared "
     "distances differ by 1 near 1.6e19: the exact one wins though drawn second.",
     [sp(2, "a", 1 * IN, 0, w=0, h=0), sp(3, "b", 5 * IN, 0, w=0, h=0)]
     + [sp(10 + k, f"r{k}", k * IN, 3 * IN, w=0, h=0) for k in range(6)]
     + [sp(20, "a", 1 * IN, IN, prst="ellipse", w=0, h=0), sp(21, "b", 5 * IN, IN, prst="ellipse", w=0, h=0)]
     + [sp(30 + k, f"e{k}", k * IN, 4 * IN, prst="ellipse", w=0, h=0) for k in range(7)]
     + [sp(40, "t", 6 * IN, 6 * IN, prst="triangle", w=0, h=0),
        sp(50, "s", raw=('x="-999999999" y="0"', 'cx="0" cy="0"'), prst="diamond")],
     [sp(4, "c", 4 * IN, 0, w=0, h=0), sp(5, "d", 8 * IN, 0, w=0, h=0)]
     + [sp(110 + k, f"R{k}", k * IN, 3 * IN, w=0, h=0) for k in range(6)]
     + [sp(22, "c", 4 * IN, IN, prst="ellipse", w=0, h=0), sp(23, "d", 8 * IN, IN, prst="ellipse", w=0, h=0)]
     + [sp(130 + k, f"E{k}", k * IN, 4 * IN, prst="ellipse", w=0, h=0) for k in range(7)]
     + [sp(41, "t1", 6 * IN, 5 * IN, prst="triangle", w=0, h=0), sp(42, "t2", 7 * IN, 6 * IN, prst="triangle", w=0, h=0),
        sp(43, "t3", 6 * IN, 7 * IN, prst="triangle", w=0, h=0),
        sp(51, "B", raw=('x="999999999" y="0"', 'cx="0" cy="1"'), prst="diamond"),
        sp(52, "A", raw=('x="999999999" y="0"', 'cx="0" cy="0"'), prst="diamond")])


def nest(levels, leaf):
    g = leaf
    for k in range(levels):
        g = grp(900 + k, f"n{k}", [g])
    return g


pair("morph-groups",
     "R34 group content. 2 and 3: 257 members each, alike but for the 257th (past MORPH_CAPS.members): they pair. "
     "4 and 5: eight groups deep (the top-level group at level 0, the innermost at 7), a rectangle against an ellipse "
     "inside the innermost: it is listed, so they do not pair. 6 and 7: the same nine groups deep: the innermost group is "
     "at level 8 and lists no members, so they pair. 8 and 9: one member's words differ: no pair. A `!!` name is compared "
     "exactly: '!!Hero' and '!!hero' do not pair, and neither pairs with anything else.",
     [grp(2, "G", [sp(100 + k, "m", k, 0) for k in range(256)] + [sp(400, "m", 0, 0, prst="ellipse")]),
      nest(8, sp(500, "leaf", 0, 0)).replace('id="907" name="n7"', 'id="4" name="Deep"', 1),
      nest(9, sp(600, "leaf", 0, 0)).replace('id="908" name="n8"', 'id="6" name="Deeper"', 1),
      grp(8, "T", [sp(700, "m", 0, 0, body=para(run("one")))], y=3 * IN),
      sp(10, "!!Hero", 0, 5 * IN)],
     [grp(3, "G", [sp(100 + k, "m", k, 0) for k in range(256)] + [sp(401, "m", 0, 0, prst="triangle")], x=IN),
      nest(8, sp(501, "leaf", 0, 0, prst="ellipse")).replace('id="907" name="n7"', 'id="5" name="Deep"', 1),
      nest(9, sp(601, "leaf", 0, 0, prst="ellipse")).replace('id="908" name="n8"', 'id="7" name="Deeper"', 1),
      grp(9, "T", [sp(701, "m", 0, 0, body=para(run("two")))], y=3 * IN),
      sp(11, "!!hero", 0, 5 * IN)])


def bare(id):
    return f'<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="s"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/></p:sp>'


write("before/morph-too-many", slide("The slide shown before cases/morph-too-many.xml.", [sp(2, "A")]))
write("morph-too-many", slide("R34 caps: 501 shapes with ids, one past MORPH_CAPS.shapes (and 20 without ids, which "
                              "count nothing): no pairs, approximate too-many-shapes; the transition is still read.",
                              [bare(2 + k) for k in range(501)] + [bare("x") for _ in range(20)], MORPH))
write("before/morph-unreadable", '<?xml version="1.0" encoding="UTF-8"?>\n<!-- Not XML the scanner reads: the slide shown before cases/morph-unreadable.xml. -->\n<p:sld xmlns:p="' + P + '"><p:cSld>\n')
write("morph-unreadable", slide("R34 caps: the slide shown before is XML the scanner refuses: no pairs, approximate unreadable.", [sp(2, "A")], MORPH))

write("transition-cut-true", slide("R14: thruBlk 'true' is through black as '1' is, in strict PresentationML too: cut-black.",
                                   [], '<p:transition><p:cut thruBlk="true"/></p:transition>',
                                   ns=f'xmlns:a="{A}" xmlns:p="{STRICT_P}"'))
write("transition-orient", slide("R14: orient is read from any transition element as written (PowerPoint writes it on p:split): comb, orient vert.",
                                 [], '<p:transition spd="med"><p:comb orient="vert"/></p:transition>'))
