#if os(macOS)
import AVFoundation
import Foundation
import NaturalLanguage

struct NarrationOptions: Codable, Equatable, Sendable {
    let voiceID: String
    let pace: Double

    init(voiceID: String = "", pace: Double = 1) {
        self.voiceID = voiceID
        self.pace = pace.isFinite ? min(1.2, max(0.8, pace)) : 1
    }

    // Apply the same bounds to persisted preferences and old video indexes.
    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        self.init(voiceID: try fields.decodeIfPresent(String.self, forKey: .voiceID) ?? "",
                  pace: try fields.decodeIfPresent(Double.self, forKey: .pace) ?? 1)
    }
}

struct LessonVoice: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let language: String
    let quality: AVSpeechSynthesisVoiceQuality

    var languageName: String {
        let code = Locale.Language(identifier: language).languageCode?.identifier ?? language
        return Locale.current.localizedString(forLanguageCode: code) ?? code
    }

    /// macOS can replace a super-compact asset with its compact counterpart
    /// after the first utterance. Keep the learner's accent across that change.
    func matches(_ savedID: String) -> Bool {
        if savedID == id { return true }
        guard quality == .default, !savedID.isEmpty else { return false }
        return savedID.replacingOccurrences(of: ".super-compact.", with: ".compact.") ==
            id.replacingOccurrences(of: ".super-compact.", with: ".compact.")
    }

    var title: String {
        let region = Locale.Language(identifier: language).region?.identifier
        let place = region.flatMap { Locale.current.localizedString(forRegionCode: $0) } ?? language
        let suffix = quality == .premium ? " · Premium" : quality == .enhanced ? " · Enhanced" : ""
        return "\(name) · \(place)\(suffix)"
    }
}

enum LessonVoices {
    /// Limit lesson text to Apple's local narrators. Older character voices
    /// and the Eloquence synthesizer aren't always tagged as novelty voices.
    private static func isNarrator(_ voice: AVSpeechSynthesisVoice) -> Bool {
        let id = voice.identifier
        return id.hasPrefix("com.apple.") && !id.hasPrefix("com.apple.eloquence.") &&
            (!id.hasPrefix("com.apple.speech.synthesis.voice.") || id == "com.apple.speech.synthesis.voice.Alex") &&
            voice.voiceTraits.isDisjoint(with: [.isNoveltyVoice, .isPersonalVoice])
    }

    static func installed() -> [LessonVoice] {
        let local = languageKey(AVSpeechSynthesisVoice.currentLanguageCode())
        var seen = Set<String>()
        // A named voice may have both compact and super-compact assets.
        // Prefer compact, but keep distinct Enhanced and Premium downloads.
        let catalog = AVSpeechSynthesisVoice.speechVoices().filter(isNarrator).sorted { $0.identifier < $1.identifier }
        return catalog.compactMap { entry -> LessonVoice? in
            guard let v = AVSpeechSynthesisVoice(identifier: entry.identifier), isNarrator(v),
                  seen.insert("\(v.language)/\(v.name)/\(v.quality.rawValue)").inserted else { return nil }
            return LessonVoice(id: v.identifier, name: v.name, language: v.language, quality: v.quality)
        }.sorted { a, b in
            let first = languageKey(a.language), second = languageKey(b.language)
            if first != second { return first == local || (second != local && first < second) }
            if a.quality != b.quality { return a.quality.rawValue > b.quality.rawValue }
            return a.name.localizedStandardCompare(b.name) == .orderedAscending
        }
    }

    /// Regional accents are interchangeable within a language. Keep scripts
    /// distinct (notably Simplified and Traditional Chinese).
    private static func languageKey(_ tag: String) -> String {
        let language = Locale.Language(identifier: tag)
        let code = language.languageCode?.identifier ?? tag
        return (code == "no" ? "nb" : code) + "-" + (language.script?.identifier ?? "")
    }

    static func compatible(_ voices: [LessonVoice], language: String) -> [LessonVoice] {
        let key = languageKey(language)
        return voices.filter { languageKey($0.language) == key }
    }

    static func select(from voices: [LessonVoice], language: String, preferredID: String = "",
                       systemID: String? = nil) -> LessonVoice? {
        let candidates = compatible(voices, language: language)
        if let preferred = candidates.first(where: { $0.matches(preferredID) }) { return preferred }
        // In Automatic, prefer better speech even if it uses another accent.
        return candidates.max { a, b in
            if a.quality != b.quality { return a.quality.rawValue < b.quality.rawValue }
            if (a.language == language) != (b.language == language) { return b.language == language }
            if (a.id == systemID) != (b.id == systemID) { return b.id == systemID }
            return a.id > b.id
        }
    }

    static func resolve(for text: String, preferredID: String) throws -> AVSpeechSynthesisVoice {
        let catalog = installed()
        let language = NLLanguageRecognizer.dominantLanguage(for: text)?.rawValue
            ?? catalog.first(where: { $0.matches(preferredID) })?.language
            ?? AVSpeechSynthesisVoice.currentLanguageCode()
        let standard = AVSpeechSynthesisVoice(language: language)
        guard let selected = select(from: catalog, language: language, preferredID: preferredID,
                                    systemID: standard?.identifier),
              let voice = AVSpeechSynthesisVoice(identifier: selected.id), isNarrator(voice) else {
            let name = Locale.current.localizedString(forIdentifier: language) ?? language
            throw VideoError("Download an Apple voice for \(name) in System Settings → Accessibility → Read & Speak.")
        }
        return voice
    }

    /// A short preview can be mistaken for a neighboring language. Always
    /// audition the actual choice when the learner selects a named voice.
    static func resolvePreview(for text: String, preferredID: String) throws -> AVSpeechSynthesisVoice {
        if preferredID.isEmpty { return try resolve(for: text, preferredID: "") }
        guard let choice = installed().first(where: { $0.matches(preferredID) }),
              let voice = AVSpeechSynthesisVoice(identifier: choice.id), isNarrator(voice) else {
            throw VideoError("This voice is no longer installed. Choose another voice or Automatic.")
        }
        return voice
    }

    static func sample(for language: String) -> String {
        let locale = Locale.Language(identifier: language)
        switch locale.languageCode?.identifier {
        case "ar": return "كيف تتذكر فكرة جديدة؟ اشرحها بكلماتك، ثم راجع ما فاتك."
        case "bg": return "Как да запомниш една идея? Обясни я със свои думи и после виж какво си пропуснал."
        case "bn": return "নতুন কোনো ধারণা কীভাবে মনে রাখবেন? নিজের ভাষায় বুঝিয়ে বলুন, তারপর দেখুন কী বাদ পড়েছে।"
        case "ca": return "Com pots recordar una idea? Explica-la amb les teves paraules i mira què t’has deixat."
        case "cs": return "Jak si zapamatovat novou myšlenku? Zkuste ji vysvětlit vlastními slovy a pak si ověřte, co vám uniklo."
        case "da": return "Hvordan husker du en ny idé? Forklar den med dine egne ord, og se så, hvad du har glemt."
        case "de": return "Wie bleibt eine Idee im Kopf? Erkläre sie mit eigenen Worten und prüfe dann, was noch fehlt."
        case "el": return "Πώς θυμάσαι μια νέα ιδέα; Εξήγησέ τη με δικά σου λόγια και μετά δες τι ξέχασες."
        case "es": return "¿Cómo puedes recordar una idea? Explícala con tus propias palabras y luego comprueba si te faltó algo."
        case "fi": return "Miten saat uuden ajatuksen jäämään mieleen? Selitä se omin sanoin ja tarkista sitten, mitä jäi puuttumaan."
        case "fr": return "Comment retenir une idée ? Expliquez-la avec vos propres mots, puis vérifiez ce que vous avez oublié."
        case "he": return "איך זוכרים רעיון חדש? נסו להסביר אותו במילים שלכם, ואז בדקו מה שכחתם."
        case "hi": return "कोई नई बात कैसे याद रखें? उसे अपने शब्दों में समझाएँ, फिर देखें कि क्या छूट गया।"
        case "hr": return "Kako zapamtiti novu ideju? Objasni je svojim riječima, pa provjeri što nedostaje."
        case "hu": return "Hogyan jegyezhetsz meg egy új gondolatot? Mondd el a saját szavaiddal, majd nézd meg, mi maradt ki."
        case "id": return "Bagaimana cara mengingat sebuah ide? Jelaskan dengan kata-katamu sendiri, lalu periksa apa yang terlewat."
        case "it": return "Come ricordare un’idea? Prova a spiegarla con parole tue, poi controlla se hai dimenticato qualcosa."
        case "ja": return "新しい考えを覚えるには、どうすればいいでしょうか？自分の言葉で説明してから、何が抜けていたか確かめてみましょう。"
        case "kn": return "ಹೊಸ ವಿಚಾರವನ್ನು ನೆನಪಿಟ್ಟುಕೊಳ್ಳುವುದು ಹೇಗೆ? ಅದನ್ನು ನಿಮ್ಮದೇ ಮಾತುಗಳಲ್ಲಿ ವಿವರಿಸಿ, ನಂತರ ಏನು ಬಿಟ್ಟಿದ್ದೀರಿ ಎಂದು ನೋಡಿ."
        case "ko": return "새로운 내용을 어떻게 기억할 수 있을까요? 자신의 말로 설명한 다음, 빠진 부분이 있는지 확인해 보세요."
        case "ms": return "Bagaimana cara mengingati idea baharu? Terangkan dengan kata-kata sendiri, kemudian semak perkara yang tertinggal."
        case "nb", "no": return "Hvordan husker du en ny idé? Forklar den med egne ord, og sjekk hva du glemte."
        case "nl": return "Hoe onthoud je een nieuw idee? Leg het in je eigen woorden uit en kijk dan wat je vergeten bent."
        case "pl": return "Jak zapamiętać nowy pomysł? Wyjaśnij go własnymi słowami, a potem sprawdź, czego brakuje."
        case "pt": return "Como lembrar uma ideia? Tente explicá-la com as suas palavras e depois veja se faltou alguma coisa."
        case "ro": return "Cum poți reține o idee nouă? Explic-o în cuvintele tale, apoi verifică ce ai omis."
        case "ru": return "Как запомнить новую идею? Объясните её своими словами, а затем проверьте, что вы упустили."
        case "sk": return "Ako si zapamätať novú myšlienku? Vysvetli ju vlastnými slovami a potom skontroluj, čo chýba."
        case "sl": return "Kako si lahko zapomnite novo zamisel? Poskusite jo razložiti s svojimi besedami, nato pa preverite, kaj ste izpustili."
        case "sv": return "Hur kommer du ihåg en ny idé? Förklara den med egna ord och se sedan vad du glömde."
        case "ta": return "ஒரு புதிய கருத்தை எப்படி நினைவில் வைப்பது? அதை உங்கள் சொந்த வார்த்தைகளில் விளக்கி, பிறகு எதை மறந்துவிட்டீர்கள் என்று பாருங்கள்."
        case "te": return "కొత్త ఆలోచనను ఎలా గుర్తుంచుకోవాలి? మీ సొంత మాటల్లో వివరించండి, ఆ తర్వాత ఏం మర్చిపోయారో చూడండి."
        case "th": return "ทำอย่างไรถึงจะจำแนวคิดใหม่ได้ดีขึ้น? ลองอธิบายด้วยคำพูดของคุณเอง แล้วดูว่ามีอะไรตกหล่นไปบ้าง"
        case "tr": return "Yeni bir fikri nasıl hatırlarsın? Kendi sözlerinle anlat, sonra neyi atladığını kontrol et."
        case "uk": return "Як запам’ятати нову ідею? Поясніть її своїми словами, а потім перевірте, що ви пропустили."
        case "vi": return "Làm sao để nhớ một ý tưởng mới? Hãy diễn đạt bằng lời của bạn, rồi kiểm tra xem còn thiếu điều gì."
        case "yue": return "點樣先可以記住一個新概念？試吓用自己嘅說話解釋，再睇吓有冇遺漏。"
        case "zh":
            return locale.script?.identifier == "Hant"
                ? "怎樣才能記住一個新概念？試著用自己的話解釋，再看看遺漏了什麼。"
                : "怎样才能记住一个新概念？试着用自己的话解释，再看看遗漏了什么。"
        default: return "What makes an idea stick? Try explaining it in your own words, then check what you missed."
        }
    }
}
#endif
