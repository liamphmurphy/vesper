import Foundation

/// Offline, zero-dependency Public Suffix List (PSL) matcher covering both ICANN
/// multi-label TLDs (including wildcard and exception rules) and private multi-tenant
/// hosting, cloud, SaaS, and dynamic-DNS suffixes.
///
/// Used by Browser AutoFill to compute registrable domains (eTLD+1) so credentials
/// saved for one tenant (e.g. `alice.github.io`, `app.vercel.app`, `bank.co.in`) are
/// never offered on a sibling tenant (`evil.github.io`, `attacker.vercel.app`, `evil.co.in`).
public enum PublicSuffixList {
    // MARK: - Host Normalization & Classification

    /// Normalizes a raw host or URL string into a lowercase hostname without scheme,
    /// port, trailing dots, or IPv6 brackets. Returns `nil` for empty or malformed inputs.
    public static func normalizeHost(_ raw: String) -> String? {
        var host = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !host.isEmpty else { return nil }

        if host.contains("://") {
            guard let parsed = URL(string: host), let parsedHost = parsed.host, !parsedHost.isEmpty else {
                return nil
            }
            host = parsedHost.lowercased()
            if host.hasPrefix("["), host.hasSuffix("]") {
                host = String(host.dropFirst().dropLast())
            }
        } else if host.hasPrefix("[") {
            guard let closeBracket = host.firstIndex(of: "]") else { return nil }
            let afterBracket = host[host.index(after: closeBracket)...]
            if !afterBracket.isEmpty {
                guard afterBracket.hasPrefix(":"),
                      afterBracket.count > 1,
                      afterBracket.dropFirst().allSatisfy(\.isASCIIDigit)
                else { return nil }
            }
            host = String(host[host.index(after: host.startIndex)..<closeBracket])
        } else {
            // Strip `:port` only when there is a single colon (so IPv6 literals are preserved).
            let firstColon = host.firstIndex(of: ":")
            let lastColon = host.lastIndex(of: ":")
            if let colon = firstColon, colon == lastColon {
                let portPart = host[host.index(after: colon)...]
                guard !portPart.isEmpty, portPart.allSatisfy(\.isASCIIDigit) else { return nil }
                host = String(host[..<colon])
            }
        }

        while host.hasSuffix(".") {
            host.removeLast()
        }

        guard !host.isEmpty, host.count <= 253 else { return nil }
        let forbidden = CharacterSet(charactersIn: "/?#@\\[]").union(.whitespacesAndNewlines)
        guard host.rangeOfCharacter(from: forbidden) == nil else { return nil }

        // Allow IPv6 literals containing colons; reject malformed dot placement on hostnames.
        if !host.contains(":") {
            guard !host.hasPrefix("."), !host.contains("..") else { return nil }
        }
        return host
    }

    /// Returns `true` if the normalized host is an IPv4 or IPv6 address literal.
    public static func isIPAddress(_ host: String) -> Bool {
        if host.contains(":") {
            // Basic IPv6 literal check: hex digits, colons, and optional embedded IPv4 dots.
            return host.allSatisfy { $0.isASCIIHexDigit || $0 == ":" || $0 == "." }
        }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        if labels.count == 4, labels.allSatisfy({ !$0.isEmpty && $0.allSatisfy(\.isASCIIDigit) && UInt8($0) != nil }) {
            return true
        }
        return false
    }

    // MARK: - Public Suffix & Registrable Domain Resolution

    /// Returns the public suffix (eTLD) for `rawHost`, or `nil` if `rawHost` is invalid or an IP literal.
    public static func publicSuffix(for rawHost: String) -> String? {
        guard let host = normalizeHost(rawHost), !isIPAddress(host) else { return nil }
        let labels = host.split(separator: ".").map(String.init)
        guard !labels.isEmpty else { return nil }
        // Numeric-only TLDs are not valid DNS public suffixes (e.g. shorthand IPv4 like 127.1).
        if let last = labels.last, last.allSatisfy(\.isASCIIDigit) {
            return nil
        }
        let suffixLabelCount = publicSuffixLabelCount(for: labels)
        return labels.suffix(suffixLabelCount).joined(separator: ".")
    }

    /// Returns `true` if `rawHost` is itself a public suffix (e.g. `github.io`, `co.uk`, `com`, `localhost`).
    public static func isPublicSuffix(_ rawHost: String) -> Bool {
        guard let host = normalizeHost(rawHost), !isIPAddress(host) else { return false }
        let labels = host.split(separator: ".").map(String.init)
        guard !labels.isEmpty else { return false }
        if let last = labels.last, last.allSatisfy(\.isASCIIDigit) {
            return false
        }
        return labels.count <= publicSuffixLabelCount(for: labels)
    }

    /// Returns the registrable domain (eTLD+1) for `rawHost`, or `nil` if `rawHost` is an IP literal,
    /// single-label host, invalid host, or itself a public suffix (such as `github.io` or `co.uk`).
    public static func registrableDomain(for rawHost: String) -> String? {
        guard let host = normalizeHost(rawHost), !isIPAddress(host) else { return nil }
        let labels = host.split(separator: ".").map(String.init)
        guard labels.count >= 2 else { return nil }
        if let last = labels.last, last.allSatisfy(\.isASCIIDigit) {
            return nil
        }
        let suffixLabelCount = publicSuffixLabelCount(for: labels)
        guard labels.count > suffixLabelCount else { return nil }
        return labels.suffix(suffixLabelCount + 1).joined(separator: ".")
    }

    /// Returns the credential domain group for `rawHost`:
    /// - The registrable domain (eTLD+1) when one exists (e.g. `sub.alice.github.io` -> `alice.github.io`).
    /// - The full normalized host for IP addresses, single-label hosts (`localhost`), or bare public
    ///   suffixes (`github.io`, `co.uk`) so bare suffixes never group with subdomains.
    public static func domainGroup(for rawHost: String) -> String {
        guard let host = normalizeHost(rawHost) else {
            return rawHost.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        }
        if let registrable = registrableDomain(for: host) {
            return registrable
        }
        return host
    }

    // MARK: - PSL Rule Engine

    /// Evaluates the standard PSL algorithm (exceptions > longest exact/wildcard > implicit `*` TLD).
    private static func publicSuffixLabelCount(for labels: [String]) -> Int {
        let count = labels.count
        guard count > 1 else { return count }

        // 1. Exception rules (`!rule`) always take highest priority; longest match wins.
        for i in 0..<count {
            let candidate = labels[i...].joined(separator: ".")
            if exceptionRules.contains(candidate) {
                return max(1, count - i - 1)
            }
        }

        // 2. Longest matching exact or wildcard rule; default is 1 (implicit `*` TLD rule).
        var best = 1
        for i in 0..<count {
            let candidate = labels[i...].joined(separator: ".")
            let suffixLen = count - i
            if exactRules.contains(candidate) {
                if suffixLen > best { best = suffixLen }
            }
            if i > 0 && wildcardParents.contains(candidate) {
                let wildcardLen = suffixLen + 1
                if wildcardLen > best { best = wildcardLen }
            }
        }
        return best
    }

    // MARK: - Embedded PSL Rules

    /// Exception rules (`!host` in the Mozilla PSL).
    private static let exceptionRules: Set<String> = [
        "www.ck",
        "city.kawasaki.jp",
        "city.kitakyushu.jp",
        "city.kobe.jp",
        "city.nagoya.jp",
        "city.sapporo.jp",
        "city.sendai.jp",
        "city.yokohama.jp",
    ]

    /// Parent suffixes for wildcard rules (`*.parent` in the Mozilla PSL).
    private static let wildcardParents: Set<String> = [
        // ICANN country-code wildcards
        "bd", "bn", "ck", "er", "fk", "gu", "jm", "kh", "kw", "mm", "np", "pg", "ye", "zm", "zw",
        // Japanese designated-city wildcards
        "kawasaki.jp", "kitakyushu.jp", "kobe.jp", "nagoya.jp", "sapporo.jp", "sendai.jp", "yokohama.jp",
        // Private cloud wildcards
        "compute.amazonaws.com",
        "compute-1.amazonaws.com",
        "elb.amazonaws.com",
        "execute-api.amazonaws.com",
        "dualstack.amazonaws.com",
    ]

    /// Exact multi-label ICANN and private multi-tenant public suffixes.
    private static let exactRules: Set<String> = [
        // Reserved loopback isolation so `app1.localhost` and `app2.localhost` stay distinct.
        "localhost",

        // MARK: ICANN Multi-Label TLDs

        // .uk
        "ac.uk", "co.uk", "gov.uk", "ltd.uk", "me.uk", "mil.uk", "mod.uk",
        "net.uk", "nhs.uk", "org.uk", "plc.uk", "police.uk", "sch.uk",

        // .au
        "asn.au", "com.au", "conf.au", "edu.au", "gov.au", "id.au", "info.au",
        "net.au", "org.au", "oz.au",
        "act.au", "nsw.au", "nt.au", "qld.au", "sa.au", "tas.au", "vic.au", "wa.au",
        "act.edu.au", "nsw.edu.au", "nt.edu.au", "qld.edu.au", "sa.edu.au", "tas.edu.au", "vic.edu.au", "wa.edu.au",
        "qld.gov.au", "sa.gov.au", "tas.gov.au", "vic.gov.au", "wa.gov.au",

        // .nz
        "ac.nz", "co.nz", "cri.nz", "geek.nz", "gen.nz", "govt.nz", "health.nz",
        "iwi.nz", "kiwi.nz", "maori.nz", "mil.nz", "net.nz", "org.nz",
        "parliament.nz", "school.nz",

        // .in
        "5g.in", "6g.in", "ac.in", "ai.in", "am.in", "bihar.in", "biz.in", "business.in",
        "ca.in", "cn.in", "co.in", "com.in", "coop.in", "cs.in", "delhi.in", "dr.in",
        "edu.in", "er.in", "firm.in", "gen.in", "gov.in", "gujarat.in", "ind.in",
        "info.in", "int.in", "internet.in", "io.in", "me.in", "mil.in", "net.in",
        "nic.in", "org.in", "pg.in", "post.in", "pro.in", "res.in", "travel.in",
        "tv.in", "uk.in", "up.in", "us.in",

        // .jp
        "ac.jp", "ad.jp", "co.jp", "ed.jp", "go.jp", "gr.jp", "lg.jp", "ne.jp", "or.jp",
        "aichi.jp", "akita.jp", "aomori.jp", "chiba.jp", "ehime.jp", "fukui.jp",
        "fukuoka.jp", "fukushima.jp", "gifu.jp", "gunma.jp", "hiroshima.jp", "hokkaido.jp",
        "hyogo.jp", "ibaraki.jp", "ishikawa.jp", "iwate.jp", "kagawa.jp", "kagoshima.jp",
        "kanagawa.jp", "kochi.jp", "kumamoto.jp", "kyoto.jp", "mie.jp", "miyagi.jp",
        "miyazaki.jp", "nagano.jp", "nagasaki.jp", "nara.jp", "niigata.jp", "oita.jp",
        "okayama.jp", "okinawa.jp", "osaka.jp", "saga.jp", "saitama.jp", "shiga.jp",
        "shimane.jp", "shizuoka.jp", "tochigi.jp", "tokushima.jp", "tokyo.jp", "tottori.jp",
        "toyama.jp", "wakayama.jp", "yamagata.jp", "yamaguchi.jp", "yamanashi.jp",

        // .kr
        "ac.kr", "busan.kr", "chungbuk.kr", "chungnam.kr", "co.kr", "daegu.kr",
        "daejeon.kr", "es.kr", "gangwon.kr", "go.kr", "gwangju.kr", "gyeongbuk.kr",
        "gyeonggi.kr", "gyeongnam.kr", "hs.kr", "incheon.kr", "jeju.kr", "jeonbuk.kr",
        "jeonnam.kr", "kg.kr", "mil.kr", "ms.kr", "ne.kr", "or.kr", "pe.kr",
        "re.kr", "sc.kr", "seoul.kr", "ulsan.kr",

        // .cn
        "ac.cn", "com.cn", "edu.cn", "gov.cn", "mil.cn", "net.cn", "org.cn",
        "ah.cn", "bj.cn", "cq.cn", "fj.cn", "gd.cn", "gs.cn", "gx.cn", "gz.cn",
        "ha.cn", "hb.cn", "he.cn", "hi.cn", "hk.cn", "hl.cn", "hn.cn", "jl.cn",
        "js.cn", "jx.cn", "ln.cn", "mo.cn", "nm.cn", "nx.cn", "qh.cn", "sc.cn",
        "sd.cn", "sh.cn", "sn.cn", "sx.cn", "tj.cn", "tw.cn", "xj.cn", "xz.cn",
        "yn.cn", "zj.cn",

        // .tw / .hk / .mo / .sg / .my / .id / .th / .vn / .ph / .pk
        "club.tw", "com.tw", "ebiz.tw", "edu.tw", "game.tw", "gov.tw", "idv.tw", "mil.tw", "net.tw", "org.tw",
        "com.hk", "edu.hk", "gov.hk", "idv.hk", "net.hk", "org.hk",
        "com.mo", "edu.mo", "gov.mo", "net.mo", "org.mo",
        "com.sg", "edu.sg", "gov.sg", "net.sg", "org.sg", "per.sg",
        "com.my", "edu.my", "gov.my", "mil.my", "name.my", "net.my", "org.my",
        "ac.id", "biz.id", "co.id", "desa.id", "go.id", "mil.id", "my.id", "net.id", "or.id", "ponpes.id", "sch.id", "web.id",
        "ac.th", "co.th", "go.th", "in.th", "mi.th", "net.th", "or.th",
        "ac.vn", "biz.vn", "com.vn", "edu.vn", "gov.vn", "health.vn", "info.vn", "int.vn", "name.vn", "net.vn", "org.vn", "pro.vn",
        "com.ph", "edu.ph", "gov.ph", "i.ph", "mil.ph", "net.ph", "ngo.ph", "org.ph",
        "biz.pk", "com.pk", "edu.pk", "fam.pk", "gob.pk", "gok.pk", "gon.pk", "gop.pk", "gos.pk", "gov.pk", "net.pk", "org.pk", "web.pk",

        // Middle East & Africa (.il, .tr, .sa, .ae, .qa, .om, .bh, .jo, .lb, .eg, .ma, .ng, .ke, .gh, .tz, .ug, .za)
        "ac.il", "co.il", "gov.il", "idf.il", "k12.il", "muni.il", "net.il", "org.il",
        "av.tr", "bbs.tr", "bel.tr", "biz.tr", "com.tr", "dr.tr", "edu.tr", "gen.tr", "gov.tr",
        "info.tr", "k12.tr", "kep.tr", "mil.tr", "name.tr", "net.tr", "org.tr", "pol.tr", "tel.tr", "tsk.tr", "tv.tr", "web.tr",
        "com.sa", "edu.sa", "gov.sa", "med.sa", "net.sa", "org.sa", "pub.sa", "sch.sa",
        "ac.ae", "co.ae", "gov.ae", "mil.ae", "net.ae", "org.ae", "sch.ae",
        "com.qa", "edu.qa", "gov.qa", "mil.qa", "name.qa", "net.qa", "org.qa", "sch.qa",
        "co.om", "com.om", "edu.om", "gov.om", "med.om", "museum.om", "net.om", "org.om", "pro.om",
        "com.bh", "edu.bh", "gov.bh", "net.bh", "org.bh",
        "com.jo", "edu.jo", "gov.jo", "mil.jo", "name.jo", "net.jo", "org.jo", "sch.jo",
        "com.lb", "edu.lb", "gov.lb", "net.lb", "org.lb",
        "com.eg", "edu.eg", "eun.eg", "gov.eg", "mil.eg", "name.eg", "net.eg", "org.eg", "sci.eg",
        "ac.ma", "co.ma", "gov.ma", "net.ma", "org.ma", "press.ma",
        "com.ng", "edu.ng", "gov.ng", "i.ng", "mil.ng", "mobi.ng", "name.ng", "net.ng", "org.ng", "sch.ng",
        "ac.ke", "co.ke", "go.ke", "info.ke", "me.ke", "mobi.ke", "ne.ke", "or.ke", "sc.ke",
        "com.gh", "edu.gh", "gov.gh", "mil.gh", "org.gh",
        "ac.tz", "co.tz", "go.tz", "hotel.tz", "info.tz", "me.tz", "mil.tz", "mobi.tz", "ne.tz", "or.tz", "sc.tz", "tv.tz",
        "ac.ug", "co.ug", "com.ug", "go.ug", "ne.ug", "or.ug", "org.ug", "sc.ug",
        "ac.za", "agric.za", "alt.za", "co.za", "edu.za", "gov.za", "grondar.za", "law.za",
        "mil.za", "net.za", "ngo.za", "nis.za", "nom.za", "org.za", "school.za", "tm.za", "web.za",

        // Americas (.br, .mx, .ar, .co, .pe, .cr, .cl, .ec, .uy, .ve, .bo, .py, .gt, .pa, .do, .sv, .hn, .ni, .ca, .us)
        "adm.br", "adv.br", "agr.br", "am.br", "app.br", "arq.br", "art.br", "ato.br", "b.br",
        "bio.br", "blog.br", "bmd.br", "cim.br", "cng.br", "cnt.br", "com.br", "coop.br", "dev.br",
        "ecn.br", "eco.br", "edu.br", "emp.br", "eng.br", "esp.br", "etc.br", "eti.br", "far.br",
        "flog.br", "fm.br", "fnd.br", "fot.br", "fst.br", "g12.br", "ggf.br", "gov.br", "imb.br",
        "ind.br", "inf.br", "jor.br", "jus.br", "leg.br", "lel.br", "mat.br", "med.br", "mil.br",
        "mp.br", "mus.br", "net.br", "nom.br", "not.br", "ntr.br", "odo.br", "org.br", "ppg.br",
        "pro.br", "psc.br", "psi.br", "qsl.br", "radio.br", "rec.br", "slg.br", "srv.br", "taxi.br",
        "teo.br", "tmp.br", "trd.br", "tur.br", "tv.br", "vet.br", "vlog.br", "wiki.br", "zlg.br",
        "com.mx", "edu.mx", "gob.mx", "net.mx", "org.mx",
        "com.ar", "coop.ar", "edu.ar", "gob.ar", "gov.ar", "int.ar", "mil.ar", "musica.ar", "net.ar", "org.ar", "seg.ar", "senasa.ar", "tur.ar",
        "arts.co", "com.co", "edu.co", "firm.co", "gov.co", "info.co", "int.co", "mil.co", "net.co", "nom.co", "org.co", "rec.co", "web.co",
        "com.pe", "edu.pe", "gob.pe", "mil.pe", "net.pe", "nom.pe", "org.pe",
        "ac.cr", "co.cr", "ed.cr", "fi.cr", "go.cr", "or.cr", "sa.cr",
        "co.cl", "gob.cl", "gov.cl", "mil.cl",
        "com.ec", "edu.ec", "fin.ec", "gob.ec", "gov.ec", "info.ec", "k12.ec", "med.ec", "mil.ec", "net.ec", "org.ec", "pro.ec",
        "com.uy", "edu.uy", "gub.uy", "mil.uy", "net.uy", "org.uy",
        "arts.ve", "co.ve", "com.ve", "e12.ve", "edu.ve", "firm.ve", "gob.ve", "gov.ve", "info.ve", "int.ve", "mil.ve", "net.ve", "org.ve", "rec.ve", "store.ve", "tec.ve", "web.ve",
        "com.bo", "edu.bo", "gob.bo", "gov.bo", "int.bo", "mil.bo", "net.bo", "org.bo", "tv.bo",
        "com.py", "coop.py", "edu.py", "gov.py", "mil.py", "net.py", "org.py",
        "com.gt", "edu.gt", "gob.gt", "ind.gt", "mil.gt", "net.gt", "org.gt",
        "abo.pa", "ac.pa", "com.pa", "edu.pa", "gob.pa", "ing.pa", "med.pa", "net.pa", "nom.pa", "org.pa", "sld.pa",
        "art.do", "com.do", "edu.do", "gob.do", "gov.do", "mil.do", "net.do", "org.do", "sld.do", "web.do",
        "com.sv", "edu.sv", "gob.sv", "org.sv", "red.sv",
        "com.hn", "edu.hn", "gob.hn", "mil.hn", "net.hn", "org.hn",
        "ac.ni", "biz.ni", "co.ni", "com.ni", "edu.ni", "gob.ni", "in.ni", "info.ni", "int.ni", "mil.ni", "net.ni", "nom.ni", "org.ni", "web.ni",
        "ab.ca", "bc.ca", "gc.ca", "mb.ca", "nb.ca", "nf.ca", "nl.ca", "ns.ca", "nt.ca", "nu.ca", "on.ca", "pe.ca", "qc.ca", "sk.ca", "yk.ca",
        "dni.us", "fed.us", "isa.us", "kids.us", "nsn.us",

        // Europe (.es, .pt, .gr, .pl, .ua, .ru, .fr, .it, .at, .ro, .hu, .rs, .hr, .cy, .mt, .ee, .lv, .by, .kz)
        "com.es", "edu.es", "gob.es", "nom.es", "org.es",
        "com.pt", "edu.pt", "gov.pt", "int.pt", "net.pt", "nome.pt", "org.pt", "publ.pt",
        "com.gr", "edu.gr", "gov.gr", "net.gr", "org.gr",
        "agro.pl", "aid.pl", "atm.pl", "auto.pl", "biz.pl", "com.pl", "edu.pl", "gmina.pl", "gov.pl",
        "gsm.pl", "info.pl", "mail.pl", "media.pl", "miasta.pl", "mil.pl", "net.pl", "ngo.pl", "nom.pl",
        "org.pl", "pc.pl", "powiat.pl", "priv.pl", "realestate.pl", "rel.pl", "sex.pl", "shop.pl",
        "sklep.pl", "sos.pl", "szkola.pl", "targi.pl", "tm.pl", "tourism.pl", "travel.pl", "turystyka.pl", "waw.pl",
        "com.ua", "dnipro.ua", "edu.ua", "gov.ua", "in.ua", "kharkiv.ua", "kiev.ua", "kyiv.ua", "lviv.ua", "net.ua", "odessa.ua", "org.ua",
        "ac.ru", "com.ru", "edu.ru", "gov.ru", "int.ru", "mil.ru", "msk.ru", "net.ru", "org.ru", "pp.ru", "spb.ru",
        "asso.fr", "com.fr", "gouv.fr", "nom.fr", "prd.fr", "tm.fr",
        "edu.it", "gov.it",
        "ac.at", "co.at", "gv.at", "or.at",
        "arts.ro", "com.ro", "firm.ro", "info.ro", "nom.ro", "nt.ro", "org.ro", "rec.ro", "store.ro", "tm.ro", "www.ro",
        "co.hu", "edu.hu", "gov.hu", "org.hu",
        "ac.rs", "co.rs", "edu.rs", "gov.rs", "in.rs", "org.rs",
        "com.hr", "from.hr", "iz.hr", "name.hr",
        "ac.cy", "biz.cy", "com.cy", "ekloges.cy", "gov.cy", "ltd.cy", "mil.cy", "net.cy", "org.cy", "press.cy", "pro.cy", "tm.cy",
        "com.mt", "edu.mt", "gov.mt", "net.mt", "org.mt",
        "aip.ee", "com.ee", "edu.ee", "fie.ee", "gov.ee", "lib.ee", "med.ee", "org.ee", "pri.ee", "riik.ee",
        "asn.lv", "com.lv", "conf.lv", "edu.lv", "gov.lv", "id.lv", "mil.lv", "net.lv", "org.lv",
        "com.by", "gov.by", "mil.by", "of.by",
        "com.kz", "edu.kz", "gov.kz", "mil.kz", "net.kz", "org.kz",

        // MARK: Private Multi-Tenant Hosting, Cloud, SaaS, Blogs & Dynamic DNS

        // Static / Git / PaaS / Serverless Hosting
        "github.io",
        "githubusercontent.com",
        "app.github.dev",
        "gitlab.io",
        "bitbucket.io",
        "codeberg.page",
        "srht.site",
        "vercel.app",
        "now.sh",
        "netlify.app",
        "netlify.com",
        "pages.dev",
        "workers.dev",
        "r2.dev",
        "fly.dev",
        "herokuapp.com",
        "herokussl.com",
        "onrender.com",
        "railway.app",
        "up.railway.app",
        "web.app",
        "firebaseapp.com",
        "appspot.com",
        "cloudfunctions.net",
        "run.app",
        "a.run.app",
        "storage.googleapis.com",
        "deno.dev",
        "supabase.co",
        "supabase.in",
        "supabase.net",
        "convex.site",
        "convex.cloud",
        "glitch.me",
        "surge.sh",
        "repl.co",
        "replit.dev",
        "replit.app",
        "pythonanywhere.com",
        "koyeb.app",
        "zeabur.app",
        "adaptable.app",
        "cyclic.app",
        "deta.app",
        "val.run",
        "stackblitz.io",
        "codesandbox.io",
        "csb.app",
        "gitpod.io",
        "hf.space",
        "streamlit.app",
        "gradio.live",
        "shinyapps.io",
        "pantheonsite.io",
        "acquia-sites.com",
        "wpengine.com",
        "wpenginepowered.com",
        "kinsta.cloud",
        "cloudwaysapps.com",
        "dreamhosters.com",
        "neocities.org",
        "itch.io",

        // Cloud Providers & CDNs (AWS, Azure, DigitalOcean, Fastly, Oracle, etc.)
        "amazonaws.com",
        "s3.amazonaws.com",
        "s3-us-west-1.amazonaws.com",
        "s3-us-west-2.amazonaws.com",
        "s3-eu-west-1.amazonaws.com",
        "s3-ap-southeast-1.amazonaws.com",
        "s3-ap-northeast-1.amazonaws.com",
        "s3.us-east-1.amazonaws.com",
        "s3.us-east-2.amazonaws.com",
        "s3.us-west-1.amazonaws.com",
        "s3.us-west-2.amazonaws.com",
        "s3.eu-west-1.amazonaws.com",
        "s3.eu-west-2.amazonaws.com",
        "s3.eu-central-1.amazonaws.com",
        "s3.ap-south-1.amazonaws.com",
        "s3.ap-southeast-1.amazonaws.com",
        "s3.ap-southeast-2.amazonaws.com",
        "s3.ap-northeast-1.amazonaws.com",
        "cloudfront.net",
        "amplifyapp.com",
        "awsapprunner.com",
        "on.aws",
        "azurewebsites.net",
        "azurestaticapps.net",
        "azureedge.net",
        "azurecontainer.io",
        "azurefd.net",
        "cloudapp.azure.com",
        "cloudapp.net",
        "blob.core.windows.net",
        "web.core.windows.net",
        "file.core.windows.net",
        "database.windows.net",
        "trafficmanager.net",
        "visualstudio.com",
        "ondigitalocean.app",
        "digitaloceanspaces.com",
        "oraclecloud.com",
        "mybluemix.net",
        "aliyuncs.com",
        "myqcloud.com",
        "linodeobjects.com",
        "backblazeb2.com",
        "wasabisys.com",
        "edgecompute.app",
        "fastly.net",
        "global.ssl.fastly.net",
        "b-cdn.net",
        "akamaized.net",

        // Tunnels, Mesh VPNs & Dynamic DNS
        "ts.net",
        "tailscale.net",
        "ngrok.io",
        "ngrok-free.app",
        "ngrok-free.dev",
        "ngrok.app",
        "ngrok.dev",
        "trycloudflare.com",
        "loca.lt",
        "localtunnel.me",
        "serveo.net",
        "zrok.io",
        "bore.pub",
        "duckdns.org",
        "ddns.net",
        "ddnsking.com",
        "no-ip.org",
        "no-ip.biz",
        "no-ip.info",
        "no-ip.com",
        "hopto.org",
        "zapto.org",
        "sytes.net",
        "servebeer.com",
        "servegame.com",
        "servehttp.com",
        "dyndns.org",
        "dyndns.com",
        "dyndns.info",
        "dyndns.tv",
        "dyn.com",
        "afraid.org",
        "mooo.com",
        "strangled.net",
        "chickenkiller.com",
        "freeddns.org",
        "myfritz.net",
        "synology.me",
        "diskstation.me",
        "quickconnect.to",
        "dsmynas.com",
        "myqnapcloud.com",
        "asuscomm.com",
        "tplinkdns.com",
        "nip.io",
        "sslip.io",
        "xip.io",
        "localtest.me",
        "lvh.me",

        // Multi-Tenant Blogs, CMS, Docs, Storefronts & SaaS Portals
        "blogspot.com",
        "blogspot.co.uk",
        "blogspot.de",
        "blogspot.fr",
        "blogspot.jp",
        "blogspot.ca",
        "blogspot.com.au",
        "blogspot.com.br",
        "blogspot.in",
        "wordpress.com",
        "tumblr.com",
        "medium.com",
        "substack.com",
        "ghost.io",
        "hashnode.dev",
        "notion.site",
        "shopify.com",
        "myshopify.com",
        "wixsite.com",
        "squarespace.com",
        "webflow.io",
        "carrd.co",
        "framer.website",
        "framer.app",
        "super.site",
        "weebly.com",
        "godaddysites.com",
        "bigcartel.com",
        "cargo.site",
        "gitbook.io",
        "readthedocs.io",
        "readthedocs.org",
        "mintlify.app",
        "readme.io",
        "bubbleapps.io",
        "zapier.app",
        "atlassian.net",
        "zendesk.com",
        "force.com",
        "my.salesforce.com",
        "salesforce-sites.com",
        "lightning.force.com",
        "service-now.com",
        "okta.com",
        "oktapreview.com",
        "auth0.com",
        "us.auth0.com",
        "eu.auth0.com",
        "au.auth0.com",
        "clerk.accounts.dev",
        "sharepoint.com",

        // Private Registry / Community Multi-Tenant Suffixes
        "eu.org",
        "uk.com",
        "us.com",
        "de.com",
        "co.com",
        "za.com",
        "br.com",
        "cn.com",
        "eu.com",
        "gb.com",
        "hu.com",
        "jpn.com",
        "kr.com",
        "no.com",
        "qc.com",
        "ru.com",
        "sa.com",
        "se.com",
        "uy.com",
        "uk.net",
        "gb.net",
        "se.net",
        "jp.net",
        "in.net",
    ]
}

private extension Character {
    var isASCIIDigit: Bool {
        guard let v = asciiValue else { return false }
        return v >= 48 && v <= 57
    }

    var isASCIIHexDigit: Bool {
        guard let v = asciiValue else { return false }
        return (v >= 48 && v <= 57) || (v >= 65 && v <= 70) || (v >= 97 && v <= 102)
    }
}
