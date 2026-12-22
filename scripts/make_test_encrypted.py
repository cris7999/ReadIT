# Small files encrypted by qpdf in every way: python make_test_encrypted.py FOLDER
# Needs pikepdf. The user password is "abrir" and the owner's "dueño"; in
# "empty" the user has none.
import sys
import pikepdf
from pikepdf import Encryption, Name, ObjectStreamMode, Pdf
out = sys.argv[1]
def save(name, user="abrir", owner="dueño", packed=False, **options):
    pdf = Pdf.new()
    pdf.add_blank_page(page_size=(100, 200))
    pdf.pages[0].Contents = pdf.make_stream(b"1 2 30 40 re f")
    pdf.trailer.Info = pdf.make_indirect(pikepdf.Dictionary(Title=pikepdf.String("Título secreto")))
    with pdf.open_metadata(set_pikepdf_as_editor=False) as metadata:
        metadata["dc:title"] = "Título secreto"
    mode = ObjectStreamMode.generate if packed else ObjectStreamMode.disable
    pdf.save(f"{out}/{name}.pdf", object_stream_mode=mode, deterministic_id=False,
             encryption=Encryption(user=user, owner=owner, **options))
save("rc4_40", R=2, aes=False, metadata=False)
save("rc4_128", R=3, aes=False, metadata=False)
save("rc4_filter", R=4, aes=False, metadata=False)
save("aes_128", R=4, aes=True, metadata=False)
save("aes_256_old", R=5, aes=True, metadata=True)
save("aes_256", R=6, aes=True, metadata=True)
save("packed", R=6, aes=True, metadata=True, packed=True)
save("empty", user="", R=4, aes=True, metadata=True)
