#if MENO_SAFETY_TEST && MENO_PRIVATE_REVIEW
import SwiftUI
import AppKit
import CryptoKit
import SQLite3
import MenoEngine

private enum Fault: Error { case failed, stop }
private func check(_ yes: Bool,_ name: String) throws {
    print(yes ? "PASS":"FAIL",name); fflush(stdout)
    if !yes { throw Fault.failed }
}
private func expectFailure(_ name:String,_ op:() async throws->Void) async throws {
    do { try await op() } catch { try check(true,name);return }
    try check(false,name)
}
private func sql(_ path:String,_ statement:String,write:Bool=false)throws->String {
    var h:OpaquePointer?, q:OpaquePointer?
    defer {sqlite3_finalize(q);sqlite3_close(h)}
    guard sqlite3_open_v2(path,&h,write ? SQLITE_OPEN_READWRITE : SQLITE_OPEN_READONLY,nil)==0 else {throw Fault.failed}
    if write {
        guard sqlite3_exec(h,statement,nil,nil,nil)==0 else {throw Fault.failed}
        return ""
    }
    guard sqlite3_prepare_v2(h,statement,-1,&q,nil)==0 else { throw Fault.failed }
    var rows=[String]()
    while sqlite3_step(q)==SQLITE_ROW {
        rows.append((0..<sqlite3_column_count(q)).map{sqlite3_column_text(q,$0).map{String(cString:$0)} ?? "<nil>"}.joined(separator:"|"))
    }
    return rows.joined(separator:"\n")
}
private func evidence(_ path:String)throws->String {
    let tables=["course","chunk","kc","edge","anchor","event","review","transcript","sync_course","sync_revision"]
    let values=try tables.map{try sql(path,"SELECT * FROM "+$0+" ORDER BY rowid")}
    return DraftFiles.digest(values)
}
private func engine(_ path:String)throws->Engine {
    try Engine.open(config:EngineConfig(dbPath:path,model:ModelConfig(provider:.offline,apiKey:nil,model:nil,baseUrl:nil,refusalFallback:true,reasoningEffort:nil,serviceTier:nil)))
}
private func file(_ root:URL,_ suffix:String)throws->URL {
    guard let e=FileManager.default.enumerator(at:root,includingPropertiesForKeys:nil) else {throw Fault.failed}
    for case let u as URL in e where u.lastPathComponent.hasSuffix(suffix) {return u}
    throw Fault.failed
}
private func write(_ s:String,_ url:URL)throws {try Data(s.utf8).write(to:url,options:.withoutOverwriting)}
@main struct Exercise {
    @MainActor static func main() async {
        do {try await run()} catch { print("Stopped",String(describing:type(of:error)));exit(1) }
    }
    @MainActor static func run() async throws {
        let args=CommandLine.arguments
        guard args.count==4 else {throw Fault.failed}
        let root=URL(fileURLWithPath:args[2]).standardizedFileURL
        guard root.lastPathComponent.hasPrefix("trial."),root.deletingLastPathComponent().path==URL(fileURLWithPath:ProcessInfo.processInfo.environment["TMPDIR"]!).standardizedFileURL.path else {throw Fault.failed}
        let path=root.appendingPathComponent("fiction.sqlite").path
        let vault=LocalSafety(path:path)
        if args[1]=="interrupt" {
            await vault.intercept { if $0=="staged" {print("STOP after staged bytes");fflush(stdout);_exit(0)} }
            _=try await vault.save(includeDrafts:false)
            throw Fault.failed
        }
        if args[1]=="seed" {
            guard !FileManager.default.fileExists(atPath:path) else {throw Fault.failed}
            let e=try engine(path)
            let revisions=try JSONDecoder().decode([String].self,from:Data(contentsOf:URL(fileURLWithPath:args[3])))
            _=try e.syncExchange(account:"FICTION_OWNER_7921",incoming:revisions)
            let sample=try e.courseAddSample(history:true)
            try e.courseArchive(id:sample.id)
            let row=NoteQuestion(excerpt:"A shuttle carries the weft.",question:"What carries the weft?",answer:"A shuttle")
            let c=try e.courseBuild(source:.reviewed(origin:"Weaving studio",rows:[row]),listener:IngestRelay{_ in})
            _=try e.courseSelect(id:c.id)
            if case .placement = try e.studyNext() {_=try e.studySkipPlacement()}
            let step=try e.studyPractise(kc:0)
            _=try e.studyChecked(course:c.id,displayed:step,answer:"A shuttle",option:nil,confidence:3,latencyMs:8200)
            let pending=try e.studyPractise(kc:0)
            let pass=try e.syncBegin(account:"FICTION_OWNER_7921",reset:false)
            let secret="HIDDEN_STAGING_437"
            let digest=SHA256.hash(data:Data(secret.utf8)).map{String(format:"%02x",$0)}.joined()
            _=try e.syncDownload(account:"FICTION_OWNER_7921",nonce:pass.nonce,digest:digest,tag:"PRIVATE_TAG",payload:secret)
            _=try sql(path,"UPDATE sync_pass_v2 SET token='PRIVATE_TOKEN'; CREATE TABLE private_settings(value TEXT); INSERT INTO private_settings VALUES('PRIVATE_ERROR /Users/fiction/private');",write:true)
            let files=try DraftFiles(path:path)
            guard let t=try files.ticket(c.id,step:pending) else {throw Fault.failed}
            try files.save(AnswerDraft(key:t.key,text:"A shut",pick:nil,saved:Date()),for:t)
            let proof=try evidence(path)
            try write(proof,root.appendingPathComponent("proof"))
            await vault.intercept { stage in
                if stage=="read" { _=try e.courseRename(id:c.id,title:"Later edit") }
                if stage.hasPrefix("restored:") {
                    let db=String(stage.dropFirst(9))
                    try check(try evidence(db)==proof,"full evidence before concurrent edit")
                }
            }
            let report=try await vault.save(includeDrafts:true)
            print("COUNTS",report.active,report.archived,report.answered,report.corrections,report.events,report.versions,report.conflicts,report.pending.count)
            try check(report.corrections>0 && report.conflicts>0 && report.pending==["A shut"] && report.archived==1,"correction, conflict, archive and exact pending draft")
            try check(try e.courseList().contains{$0.title=="Later edit"} && !report.titles.contains("Later edit"),"later edit remains live only")
            let copy=try file(root,".safety")
            let data=try Data(contentsOf:copy)
            let raw=String(decoding:data,as:UTF8.self).replacingOccurrences(of:"\\/",with:"/")
            try check(!["FICTION_OWNER","PRIVATE_","HIDDEN_STAGING","/Users/",pass.nonce,root.path].contains(where:raw.contains),"no binding, token, stage, machine path or private settings")
            try write(try evidence(path),root.appendingPathComponent("live"))
            return
        }
        guard args[1]=="restart" else {throw Fault.failed}
        try check((try? file(root,".partial")) != nil,"killed after write")
        let copies=try await vault.list()
        try check(copies.count==1 && (try? file(root,".partial"))==nil,"restart ignores unfinished data")
        let copy=copies[0]
        let proof=try String(contentsOf:root.appendingPathComponent("proof"),encoding:.utf8)
        let live=try String(contentsOf:root.appendingPathComponent("live"),encoding:.utf8)
        await vault.intercept { s in
            if s.hasPrefix("restored:") {
                let db=String(s.dropFirst(9))
                try check(try db != path && evidence(db)==proof && sql(db,"SELECT count(*) FROM sync_identity")=="0" && sql(db,"SELECT count(*) FROM sync_pass_v2")=="0","isolated exact restart, no enrollment")
            }
        }
        let a=try await vault.inspect(copy.id), b=try await vault.inspect(copy.id)
        try check(a.identity != b.identity && a.pending==b.pending && a.pending==["A shut"],"distinct rehearsals")
        let url=try file(root,copy.id+".safety")
        let bytes=try Data(contentsOf:url)
        let damaged=url.deletingLastPathComponent().appendingPathComponent(String(repeating:"a",count:64)+".safety")
        try bytes.prefix(20).write(to:damaged,options:.withoutOverwriting)
        try FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:damaged.path)
        await vault.intercept {_ in}
        let bad=String(repeating:"a",count:64)
        try await expectFailure("truncated file refused"){_=try await vault.inspect(bad)}
        try await vault.remove(bad)
        var object=try JSONSerialization.jsonObject(with:bytes) as! [String:Any]
        var data=object["data"] as! [String:Any]
        var revisions=data["sync_revision"] as! [Any]
        revisions.removeFirst()
        data["sync_revision"]=revisions;object["data"]=data
        let altered=try JSONSerialization.data(withJSONObject:object)
        let hash=SHA256.hash(data:altered).map{String(format:"%02x",$0)}.joined()
        let missing=url.deletingLastPathComponent().appendingPathComponent(hash+".safety")
        try altered.write(to:missing,options:.withoutOverwriting)
        try FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:missing.path)
        try await expectFailure("missing parent even with recomputed checksum"){_=try await vault.inspect(hash)}
        try await vault.remove(hash)
        await vault.intercept {if $0=="staged" {throw Fault.stop}}
        try await expectFailure("failed write leaves previous copy"){_=try await vault.save(includeDrafts:false)}
        await vault.intercept {_ in}
        let next=try await vault.save(includeDrafts:false)
        try check(next.pending.isEmpty && next.titles.contains("Later edit") && next.drafts==0,"new copy captures new edit without drafts")
        let all=try await vault.list()
        try check(all.count==2 && (try evidence(path))==live && (try Data(contentsOf:url))==bytes,"no merge or overwrite")
        let legacy=root.appendingPathComponent("legacy.sqlite").path
        try autoreleasepool { _=try engine(legacy).courseAddSample(history:true) }
        let oldTables=try sql(legacy,"SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'sync_%'").split(separator:"\n")
        for table in oldTables {_=try sql(legacy,"DROP TABLE "+table,write:true)}
        try autoreleasepool { _=try engine(legacy) }
        let previous=try await LocalSafety(path:legacy).save(includeDrafts:false)
        try check(previous.answered>0 && previous.versions==0,"migrated pre-sync store")
        _=try sql(legacy,"UPDATE course SET origin='/Users/fiction/secret.docx'",write:true)
        try await expectFailure("legacy path blocked"){_=try await LocalSafety(path:legacy).save(includeDrafts:false)}
        _=try sql(legacy,"UPDATE course SET origin='Synthetic'; DELETE FROM transcript WHERE answer IS NOT NULL",write:true)
        try await expectFailure("missing graded transcript refused"){_=try await LocalSafety(path:legacy).save(includeDrafts:false)}
        try check(try await vault.inspect(copy.id).events==a.events,"old copy still opens")
        let saved=try file(root,".draft")
        try check(try sql(path,"SELECT count(*) FROM event WHERE kind='regraded'")=="1" &&
                  sql(path,"SELECT count(*) FROM transcript WHERE grade LIKE '%second_marking%'")=="1","correction event and replacement marking")
        try check(a.answered==21 && a.events==59 && a.versions==7 && a.conflicts==3 && a.prompts==["What carries the weft?"],"independent expected counts and prompt")
        try check(try sql(path,"SELECT count(*) FROM review")=="22","review schedule count")
        let original=try Data(contentsOf:saved)
        let record=try PropertyListDecoder().decode(AnswerDraft.self,from:original)
        try PropertyListEncoder().encode(AnswerDraft(key:"wrong",text:record.text,pick:nil,saved:Date())).write(to:saved)
        try await expectFailure("mismatched draft refused"){_=try await vault.save(includeDrafts:true)}
        try original.write(to:saved)
        try check(try evidence(path)==live,"source still unchanged after fault tests")
        let multiple=root.appendingPathComponent("choices.sqlite").path
        let tutor=try engine(multiple)
        tutor.setMultipleChoice(on:true)
        let course=try tutor.courseAddSample(history:false)
        _=try tutor.courseSelect(id:course.id)
        var step=try tutor.studyNext()
        if case .placement=step {step=try tutor.studySkipPlacement()}
        let source=try DraftFiles(path:multiple)
        guard case .probe(let p)=step, p.options.count==4, let ticket=try source.ticket(course.id,step:step) else {throw Fault.failed}
        try source.save(AnswerDraft(key:ticket.key,text:"",pick:1,saved:Date()),for:ticket)
        let choices=LocalSafety(path:multiple)
        let selected=try await choices.save(includeDrafts:true)
        try check(selected.pending==["Option 2"] && selected.prompts==[p.question] && selected.answered==0,"selection retained with original prompt and no grade")
        let originalOptions=try sql(multiple,"SELECT grade FROM transcript ORDER BY seq DESC LIMIT 1")
        await choices.intercept { event in
            if event.hasPrefix("restored:") {
                try check(try sql(String(event.dropFirst(9)),"SELECT grade FROM transcript ORDER BY seq DESC LIMIT 1")==originalOptions,"exact displayed choice order")
            }
        }
        let items=try await choices.list()
        _=try await choices.inspect(items[0].id)
        _=NSApplication.shared
        for width in [355,500] {
            let view=LocalSafetyView(vault:vault,exerciseID:copy.id,exerciseDetails:width==500).padding().frame(width:CGFloat(width)).background(Color(nsColor:.windowBackgroundColor))
            let host=NSHostingView(rootView:view)
            let window=NSWindow(contentRect:NSRect(x:0,y:0,width:width,height:800),styleMask:[.borderless],backing:.buffered,defer:false)
            window.contentView=host
            try await Task.sleep(for:.milliseconds(550))
            window.setContentSize(host.fittingSize)
            host.frame.size=host.fittingSize
            host.layoutSubtreeIfNeeded()
            guard let rep=host.bitmapImageRepForCachingDisplay(in:host.bounds) else {throw Fault.failed}
            host.cacheDisplay(in:host.bounds,to:rep)
            try rep.representation(using:.png,properties:[:])!.write(to:root.appendingPathComponent("view-\(width).png"))
        }
        print("PASS native SwiftUI captures")
    }
}
#endif
