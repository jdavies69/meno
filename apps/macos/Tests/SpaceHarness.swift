// Offline-only executable. No shared defaults, API keys or real CloudKit container.
import Foundation
import CryptoKit
import SQLite3
import MenoEngine

private func expect(_ ok:Bool,_ why:String) throws {
    if !ok { print("FAIL",why); fflush(stdout); throw Failure.invalid }
}
private enum Failure:Error { case invalid, offline, fuse }
private final class Budget:@unchecked Sendable {
    private let lock = NSLock()
    private var remaining:Int64 = 100_000_000
    func set(_ n:Int64) { lock.withLock { remaining = n } }
    func get() -> Int64 { lock.withLock {remaining} }
}
private actor Relay:HistoryZone {
    var records = [(HistoryChange,Data)]()
    var pages=0, reads=0, down=0, writes=0, up=0, identities=0
    var fault = "", owner = "press"
    let budget:Budget
    init(_ budget:Budget) {self.budget=budget}
    func reset(_ f:String) {
        pages=0; reads=0; down=0; writes=0; up=0; identities=0
        fault=f; owner="press"; budget.set(f=="low" ? 0 : 100_000_000)
    }
    func identity()->String {identities+=1;return owner}
    func prepare(owner:String)->Bool {false}
    func page(since:String?) throws -> HistoryPage {
        pages+=1
        if fault=="cycle" {
            if pages>6 {throw Failure.fuse}
            return HistoryPage(changes:[],cursor:pages%2==1 ? "x":"y",more:true)
        }
        if fault=="expire" && pages==1 {throw HistoryFailure.expired}
        if fault=="cancel" && pages==3 {withUnsafeCurrentTask { $0?.cancel() }}
        if fault=="lost" && pages==3 {throw Failure.offline}
        let start=Int(since ?? "0")!,end=min(start+3,records.count)
        return HistoryPage(changes:records[start..<end].map{$0.0},cursor:String(end),more:end<records.count)
    }
    func asset(_ change:HistoryChange)throws ->Data {
        let item=records.first{$0.0.digest==change.digest}!
        reads+=1
        if fault=="missing" && change.digest==records[1].0.digest {throw HistoryFailure.incomplete}
        if fault=="switch" {owner="other"}
        if fault=="space" && reads==2 {budget.set(16*1024*1024+1)}
        if fault=="finish" && reads==records.count {budget.set(16*1024*1024+Int64(item.1.count)*2)}
        down+=item.1.count
        return item.1
    }
    func save(_ data:Data,digest:String,owner:String)throws ->String {
        if fault=="partial" && writes==1 {throw Failure.offline}
        try expect(owner==self.owner && SHA256.hash(data:data).map{String(format:"%02x",$0)}.joined()==digest,"wrong owner or digest")
        try expect(!records.contains{$0.0.digest==digest},"duplicate save")
        let tag="tag-\(records.count)"
        records.append((HistoryChange(digest:digest,tag:tag,deleted:false),data))
        up+=data.count; writes+=1
        return tag
    }
    func orderInitialPage() { records.sort { $0.1.count > $1.1.count } }
    func anchor()->(HistoryChange,Data) { records[0] }
    func changedTag() {
        let old=records[0].0
        records[0].0=HistoryChange(digest:old.digest,tag:"new",deleted:false)
    }
    func result()->[Int] { [pages,reads,down,writes,up,records.count,records.reduce(0){$0+$1.1.count},identities] }
}
private func openStore(_ path:String) async throws -> EngineClient {
    try await EngineClient.open(databasePath:path,model:ModelConfig(provider:.offline,apiKey:nil,model:nil,baseUrl:nil,refusalFallback:true,reasoningEffort:nil,serviceTier:nil))
}
private func rows(_ c:EngineClient,_ sql:String)throws->[String] {
    var db:OpaquePointer?,s:OpaquePointer?
    defer {sqlite3_finalize(s);sqlite3_close(db)}
    try expect(sqlite3_open_v2(c.engine.databasePath(),&db,SQLITE_OPEN_READONLY,nil)==0,"temporary db")
    try expect(sqlite3_prepare_v2(db,sql,-1,&s,nil)==0,sql)
    var r=[String]()
    while sqlite3_step(s)==SQLITE_ROW {r.append(String(cString:sqlite3_column_text(s,0)))}
    return r
}
private func grades(_ c:EngineClient)throws->[String] {
    try rows(c,"SELECT json_array(c.title,t.kc,t.question,t.answer,t.grade) FROM transcript t JOIN course c ON c.id=t.course_id WHERE grade IS NOT NULL ORDER BY 1")
}
private func grade(_ c:EngineClient,_ id:Int64,_ count:Int)throws {
    let e=c.engine
    _ = try e.courseSelect(id:id)
    if case .placement = try e.studyNext() { _ = try e.studySkipPlacement() }
    for _ in 0..<count {
        let step=try e.studyPractise(kc:0)
        guard case .probe(let p)=step,p.question=="What marks the paper?" else {throw Failure.invalid}
        _ = try e.studyChecked(course:id,displayed:step,answer:"Ink",option:nil,confidence:4,latencyMs:5600)
    }
}
@main struct SpaceHarness {
    static func main() async { do {try await exercise()} catch { print("STOP",error);exit(1) } }
    static func exercise() async throws {
        let fm=FileManager.default
        let root=fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at:root,withIntermediateDirectories:false,attributes:[.posixPermissions:0o700])
        defer {try? fm.removeItem(at:root)}
        var peakDisk=0
        let budget=Budget(),zone=Relay(budget)
        let a=try await openStore(root.appendingPathComponent("a").path)
        let bPath=root.appendingPathComponent("b").path
        var b=try await openStore(bPath)
        let n=CommandLine.arguments.contains("--small") ? 3 : 36
        let row=NoteQuestion(excerpt:"Ink marks the paper.",question:"What marks the paper?",answer:"Ink")
        let listener=IngestRelay{_ in}
        let first=try a.engine.courseBuild(source:.reviewed(origin:"Studio",rows:[row]),listener:listener)
        try grade(a,first.id,n)
        let second=try a.engine.courseBuild(source:.reviewed(origin:"Etching",rows:[row]),listener:listener)
        _=try a.engine.courseRename(id:second.id,title:"Etching")
        try grade(a,second.id,n)
        let old=try a.engine.courseAddSample(history:true)
        try a.engine.courseArchive(id:old.id)
        let prose=String(repeating:"Workshop log. Prepare the paper before using the press. Keep the bench clear for the next class.\n\n",count:n*32)+"The brass roller weighs 850 grams."
        let large=try a.engine.courseBuild(source:.text(title:"Notebook",origin:"Bench",text:prose),listener:listener)
        try a.engine.courseArchive(id:large.id)
        let initial=try a.engine.librarySummary(account:"press")
        print("INITIAL",initial.active,initial.archived,initial.transcripts,initial.sourceBytes,try grades(a).count)
        try expect(initial.active==2 && initial.archived==2 && !initial.bound && (try grades(a)).count>=2*n,"seed")
        print("phase pages reads down saves up versions bytes identities pending estimate elapsed_ms cpu_ms")
        @discardableResult func pass(_ label:String,_ c:EngineClient,_ fault:String="") async throws ->[Int] {
            await zone.reset(fault)
            let before=try c.engine.librarySummary(account:"press")
            let oldToken=try rows(c,"SELECT coalesce(token,'') FROM sync_pass_v2").first ?? ""
            let snapshot=try grades(c)
            let actor=CloudHistory(zone:zone,available:{budget.get()})
            let start=DispatchTime.now().uptimeNanoseconds,cpu=clock()
            var failure:Error?
            do { _=try await actor.pull(c,owner:"press");try await actor.push(c) } catch {failure=error}
            let ms=(DispatchTime.now().uptimeNanoseconds-start)/1000000
            let result=await zone.result()
            print(label,result.map(String.init).joined(separator:" "),before.pending,before.uploadBytes,ms,Int(clock()-cpu)*1000/Int(CLOCKS_PER_SEC),failure.map{String(describing:$0)} ?? "ok")
            fflush(stdout)
            let after=try c.engine.librarySummary(account:"press")
            if fault=="finish" && failure==nil {print("UNRESERVED COMMIT")} else if fault.isEmpty || fault=="expire" {
                try expect(failure==nil && after.pending==0 && !after.unfinished,label)
            } else {
                try expect(failure != nil && before.completed==after.completed && snapshot == (try grades(c)),label)
                if fault != "partial" {try expect((try rows(c,"SELECT coalesce(token,'') FROM sync_pass_v2").first ?? "")==oldToken,"cursor")}
            }
            let size=try fm.contentsOfDirectory(at:root,includingPropertiesForKeys:nil).reduce(0){try $0+($1.resourceValues(forKeys:[.fileSizeKey]).fileSize ?? 0)}
            peakDisk=max(peakDisk,size)
            try expect(size<64*1024*1024 && result[6]<16*1024*1024,"fixture disk budget")
            return result
        }
        try await pass("low",a,"low")
        let cold=try await pass("enroll",a)
        try expect(cold[4]==initial.uploadBytes,"preview bytes")
        await zone.orderInitialPage()
        try await pass("echo",a)
        let idle=try await pass("idle",a)
        try expect(idle[1]==0 && idle[3]==0,"idle assets")
        try grade(a,first.id,1)
        let one=try await pass("one",a)
        try expect(one[3]==1,"extra grade")
        for i in 0..<5 {try grade(a,first.id,1);try await pass("burst\(i)",a)}
        let fresh=try await openStore(root.appendingPathComponent("fresh").path)
        let join=try await pass("join",fresh)
        try expect(join[1]==10 && join[2]==join[6] && (try grades(fresh))==grades(a),"cold join")
        try await pass("space",b,"space")
        try await pass("missing",b,"missing")
        try await pass("switch",b,"switch")
        try await pass("late",b,"lost")
        let suspended=try await openStore(root.appendingPathComponent("pause").path)
        let interrupted=Task {try await pass("cancel",suspended,"cancel")}
        _=try await interrupted.value
        let resumed=try await pass("resume",suspended)
        try expect(try grades(a)==grades(suspended),"cancel recovery")
        b=try await openStore(bPath)
        await zone.changedTag()
        let retry=try await pass("retry",b)
        try expect(try grades(a)==grades(b),"join grades")
        try await pass("idleB",b)
        let rescan=try await pass("rescan",b,"expire")
        try expect(rescan[0]==5 && rescan[1]==10,"one rescan")
        let third=try await openStore(root.appendingPathComponent("c").path)
        let limited=try await pass("finish",third,"finish")
        print("LIMITED",limited[2],try grades(third).count)
        let limitedCount=try grades(third).count
        try await pass("spaceRetry",third)
        try expect(try grades(a)==grades(third),"space recovery")
        let cycle=try await pass("cycle",b,"cycle")
        try grade(b,try b.engine.courseList().first{$0.title=="Etching"}!.id,1)
        try grade(a,first.id,1)
        try await pass("deviceA",a)
        try await pass("deviceB",b)
        try await pass("return",a)
        try expect(try grades(a)==grades(b),"two devices")
        _=try a.engine.courseRename(id:first.id,title:"Bench A")
        _=try b.engine.courseRename(id:try b.engine.courseList().first{$0.title != "Etching"}!.id,title:"Ink bench")
        try await pass("branchA",a)
        try await pass("branchB",b)
        try await pass("rejoin",a)
        try await pass("settle",b)
        try expect(try grades(a)==grades(b) && Set(a.engine.historyVersions().map(\.hash))==Set(b.engine.historyVersions().map(\.hash)),"branch history")
        let versions=try a.engine.historyVersions()
        try expect(versions.contains{$0.conflict} && versions.contains{$0.title=="Bench A"} && versions.contains{$0.title=="Ink bench"},"branches visible")
        _=try a.engine.courseRename(id:first.id,title:"Studio A")
        _=try a.engine.courseRename(id:second.id,title:"Studio B")
        try await pass("partial",a,"partial")
        try await pass("drain",a)
        try await pass("last",b)
        try expect(try grades(a)==grades(b),"final grades")
        let ledger="SELECT json_array(root,uid,e.ts_ms,e.kind,e.kc,e.payload,t.question,t.answer,t.grade) FROM event e JOIN sync_event s USING(seq) JOIN sync_course sc ON sc.local=e.course_id LEFT JOIN transcript t USING(seq) ORDER BY root,uid"
        try expect(try rows(a,ledger)==rows(b,ledger) && grades(a).count==initial.transcripts+8,"ordered evidence and count")
        print("BRANCHES",try grades(a).count,try a.engine.historyVersions().count)
        // A failed pass must not lock an established learner out of study.
        try await pass("lowAgain",a,"low")
        try grade(a,first.id,5)
        let pending=try a.engine.librarySummary(account:"press")
        let batch=try await pass("batch",a)
        try expect(batch[3]==1 && batch[4]==pending.uploadBytes,"coalesced five answers")
        try await pass("interrupted",b,"switch")
        try await pass("reconnect",b)
        try expect(try rows(a,ledger)==rows(b,ledger) && grades(a).count==initial.transcripts+13 && grades(a)==grades(b),"offline recovery")
        print("FINAL",try grades(a).count,try a.engine.historyVersions().count,"peak sampled store bytes",peakDisk)
        #if !SPACE_BASELINE
        try expect(limitedCount==0 && resumed[1]==4,"space rollback and unchanged retry")
        let (header,data)=await zone.anchor()
        let file=root.appendingPathComponent("fixture")
        try data.write(to:file)
        do { _=try HistorySpace.readFile(file,free:16*1024*1024+1);throw Failure.invalid }
        catch HistoryFailure.space {}
        try expect(try HistorySpace.readFile(file,free:budget.get())==data,"file check")
        do {try HistorySpace.check(free:.max,bytes:.max);throw Failure.invalid}
        catch HistoryFailure.space {}
        let scratch=try await openStore(root.appendingPathComponent("fault").path)
        let engine=scratch.engine
        let nonce=try engine.syncBegin(account:"press",reset:false).nonce
        let tag=header.tag!
        func cache(_ id:String,_ payload:String?=nil)throws->Int64 {
            try engine.syncDownload(account:"press",nonce:id,digest:header.digest,tag:tag,payload:payload)
        }
        try expect(try cache(nonce,String(decoding:data,as:UTF8.self))==data.count,"stage")
        try expect((try? engine.syncBegin(account:"wrong",reset:false))==nil,"bound owner")
        let next=try engine.syncBegin(account:"press",reset:false).nonce
        try expect((try? cache(nonce))==nil,"stale nonce")
        var db:OpaquePointer?
        try expect(sqlite3_open_v2(engine.databasePath(),&db,SQLITE_OPEN_READWRITE,nil)==0,"fault store")
        let rc=sqlite3_exec(db,"UPDATE sync_download_v5 SET payload='corrupt'",nil,nil,nil)
        sqlite3_close(db)
        try expect(rc==0 && (try cache(next))==0,"reject damaged cache")
        _=try cache(next,String(decoding:data,as:UTF8.self))
        let skip=try engine.syncBegin(account:"press",reset:true)
        _=try engine.syncFinish(account:"press",nonce:skip.nonce,cursor:"empty")
        try expect(try engine.historyVersions().isEmpty && rows(scratch,"SELECT hash FROM sync_download_v5").isEmpty,"abandoned page not published")
        let final=try engine.syncBegin(account:"press",reset:false)
        _=try cache(final.nonce,String(decoding:data,as:UTF8.self))
        try engine.syncStage(account:"press",nonce:final.nonce,digest:header.digest,payload:nil)
        _=try engine.syncFinish(account:"press",nonce:final.nonce,cursor:"gone")
        try expect(try engine.historyVersions().isEmpty,"last tombstone wins")
        print("PASS hidden file size, overflow, owner, stale nonce, corruption, omitted page and physical removal")
        #endif
        try expect(cycle[0]==3 && retry[1]==5,"bounded cursor and restart reuse")
    }
}
