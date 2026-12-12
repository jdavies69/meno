"""Create only synthetic local fixtures in a fresh --packet --rich review directory."""
from pathlib import Path
import plistlib, sys, zipfile
root = Path(sys.argv[1])
root.mkdir()
def package(name, body, manifest="<manifest/>"):
    with zipfile.ZipFile(root/name, 'x', zipfile.ZIP_DEFLATED) as z:
        if name.endswith(".docx"):
            z.writestr("[Content_Types].xml", '<Types><Override ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
            z.writestr("word/header1.xml", "EXCLUDED")
            z.writestr("word/footnotes.xml", "EXCLUDED")
            z.writestr("word/document.xml", body)
        else:
            z.writestr("mimetype", "application/vnd.oasis.opendocument.text")
            z.writestr("META-INF/manifest.xml", manifest)
            z.writestr("content.xml", body)

word = '''<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>Field </w:t></w:r><w:r><w:t>team</w:t><w:br/><w:t>North</w:t></w:r>
<w:del><w:r><w:t>EXCLUDED</w:t></w:r></w:del><w:r><w:rPr><w:vanish/></w:rPr><w:t>EXCLUDED</w:t></w:r>
<w:r><w:fldChar w:fldCharType="begin"/><w:instrText>DATE</w:instrText><w:t>EXCLUDED</w:t><w:fldChar w:fldCharType="end"/></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Mass</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>14 kg</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
</w:body></w:document>'''
package("Table.docx",word)
package("External.docx",word.replace("<w:tbl>", "<w:altChunk/><w:tbl>"))
package("Large.docx","x"*4200000)
package("Locked.odt","EXCLUDED","<encryption-data/>")
package("Notes.odt",'''<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
<office:body><office:text><text:tracked-changes><text:p>EXCLUDED</text:p></text:tracked-changes>
<text:h>Coast</text:h><text:list><text:list-item><text:p>Blue<text:s/>boat<office:annotation><text:p>EXCLUDED</text:p></office:annotation><text:note><text:p>EXCLUDED</text:p></text:note></text:p></text:list-item></text:list></office:text></office:body></office:document-content>''')
(root/'Broken.docx').write_bytes((root/'Table.docx').read_bytes()[:-80])
(root/'Legacy.doc').write_bytes(bytes.fromhex("d0cf11e0"))
(root/'Entity.html').write_text('<!DOCTYPE html SYSTEM "file:///EXCLUDED"><html><body>EXCLUDED</body></html>')
(root/'Frame.html').write_text('<html><body>EXCLUDED<iframe src="https://example.invalid"></iframe></body></html>')
(root/'Board.html').write_text('''<!doctype html><html><head><title>EXCLUDED</title><link rel="stylesheet" href="https://example.invalid"></head>
<body><header>EXCLUDED</header><script>EXCLUDED</script><style>EXCLUDED</style><img src="file:///EXCLUDED" alt="EXCLUDED">
<p>The east <strong>pier</strong> contains six mooring posts.</p><ul><li>Each post weighs 24 kilograms.</li></ul>
<del>EXCLUDED</del><span hidden>EXCLUDED</span><div style="display: none">EXCLUDED</div></body></html>''')
(root/'Saved.webarchive').write_bytes(plistlib.dumps(dict(WebMainResource=dict(WebResourceData=b'<html><body><p>Red boat</p></body></html>',WebResourceMIMEType='text/html',WebResourceURL='https://example.invalid'),WebSubresources=[dict(WebResourceData=b'EXCLUDED')]),fmt=plistlib.FMT_BINARY))
(root/'Bundle.rtfd').mkdir()
(root/'Bundle.rtfd'/'TXT.rtf').write_bytes(br'{\rtf1\ansi Dock notes}')
(root/'Bundle.rtfd'/'image.jpg').write_bytes(b'EXCLUDED')
(root/'Attached.rtf').write_bytes(br'{\rtf1\ansi {\field INCLUDETEXT EXCLUDED}}')
