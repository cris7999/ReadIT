# Three glyphs in 1000 units: A is a square of 500, B a triangle, and .notdef a thin bar.
import sys
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.pens.t2CharStringPen import T2CharStringPen
out=sys.argv[1]
shapes={".notdef":[(0,0),(0,50),(50,50),(50,0)],"A":[(0,0),(0,500),(500,500),(500,0)],"B":[(0,0),(300,700),(600,0)]}
adv={".notdef":100,"A":600,"B":700}
def draw(pen,pts):
    pen.moveTo(pts[0]); [pen.lineTo(p) for p in pts[1:]]; pen.closePath(); return pen
def tables(fb):
    fb.setupHorizontalMetrics({g:(adv[g],0) for g in shapes}); fb.setupHorizontalHeader(ascent=800,descent=-200); fb.setupPost(keepGlyphNames=True)
def ttf(name,cmap,symbol=False,mac=None):
    fb=FontBuilder(1000,isTTF=True); fb.setupGlyphOrder(list(shapes)); fb.setupCharacterMap(cmap)
    if symbol:
        t=fb.font["cmap"].tables[0]; t.platformID,t.platEncID=3,0; fb.font["cmap"].tables=[t]
    if mac:
        from fontTools.ttLib.tables._c_m_a_p import CmapSubtable
        t=CmapSubtable.newSubtable(0); t.platformID,t.platEncID,t.language,t.cmap=1,0,0,mac; fb.font["cmap"].tables=[t]
    fb.setupGlyf({g:draw(TTGlyphPen(None),p).glyph() for g,p in shapes.items()}); tables(fb)
    if symbol: fb.setupPost(keepGlyphNames=False)
    fb.font["head"].created=fb.font["head"].modified=0; fb.font.recalcTimestamp=False
    fb.save(f"{out}/{name}.ttf")
ttf("unicode",{0x41:"A",0x42:"B"}); ttf("symbol",{0xF041:"B",0xF042:"A"},True)
# A font with its own codes, in the table for Mac OS.
ttf("own_codes",{0x41:"A"},mac={0x41:"B",0x42:"A"})
# A font without names or numbers, with A and B where Arial has them.
order=[".notdef"]+[f"g{i}" for i in range(1,36)]+["A","B"]
fb=FontBuilder(1000,isTTF=True); fb.setupGlyphOrder(order)
fb.setupGlyf({g:draw(TTGlyphPen(None),shapes[g]).glyph() if g in shapes else TTGlyphPen(None).glyph() for g in order})
fb.setupHorizontalMetrics({g:(adv.get(g,0),0) for g in order}); fb.setupHorizontalHeader(ascent=800,descent=-200); fb.setupPost(keepGlyphNames=False)
fb.font["head"].created=fb.font["head"].modified=0; fb.font.recalcTimestamp=False
fb.save(f"{out}/bare.ttf")
fb=FontBuilder(1000,isTTF=False); fb.setupGlyphOrder(list(shapes)); fb.setupCharacterMap({0x41:"A"})
cs={g:draw(T2CharStringPen(adv[g],None),p).getCharString() for g,p in shapes.items()}
fb.setupCFF("Test",{"FullName":"Test"},cs,{}); tables(fb)
open(f"{out}/names.cff","wb").write(fb.font.getTableData("CFF "))
# The same glyphs, called by CID: A is 5 and B is 9.
import struct
def index(items):
    if not items: return b"\0\0"
    o=[1]
    for x in items: o.append(o[-1]+len(x))
    return struct.pack(">HB",len(items),2)+b"".join(struct.pack(">H",x) for x in o)+b"".join(items)
def num(n): return b"\x1d"+struct.pack(">i",n)
def charstring(g):
    c=cs[g]; c.compile(); return c.bytecode
strings=index([b"Adobe",b"Identity"]); head=b"\1\0\4\2"+index([b"Test"])
def top(charset,select,chars,array):
    return index([num(391)+num(392)+num(0)+b"\x0c\x1e"+num(10)+b"\x0c\x22"+num(charset)+b"\x0f"+num(select)+b"\x0c\x25"+num(chars)+b"\x11"+num(array)+b"\x0c\x24"])
start=len(head)+len(top(0,0,0,0))+len(strings)+2
charset=b"\0"+struct.pack(">HH",5,9); select=b"\0\0\0\0"; chars=index([charstring(g) for g in shapes])
a=start+len(charset); b=a+len(select); c=b+len(chars)
font=index([num(0)+num(0)+b"\x12"])
open(f"{out}/cid.cff","wb").write(head+top(start,a,b,c)+strings+b"\0\0"+charset+select+chars+font)
