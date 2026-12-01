import Foundation

// MARK: - cron

/// Cron schedules in plain words, with their next runs.
public struct ChatCronSpec: ChatRichBlockSpec {
    public struct Entry: Sendable, Equatable, Hashable {
        /// The schedule as written.
        public var schedule: String
        public var label: String?
        public var command: String?
        /// nil when the schedule doesn't parse; `error` says why.
        public var parsed: Schedule?
        public var error: String?

        public init(schedule: String, label: String? = nil, command: String? = nil) {
            self.schedule = schedule
            self.label = label
            self.command = command
            switch Schedule.parse(schedule) {
            case .success(let s): parsed = s
            case .failure(let e): error = e.message
            }
        }

        /// The row's heading: the label, else the command, else the schedule.
        public var heading: String { label ?? command ?? schedule }
        public var description: String? { parsed?.description }
    }

    public var title: String?
    /// An IANA time zone name, from the block or a crontab's `CRON_TZ=`/`TZ=` line.
    public var timezone: String?
    public var entries: [Entry]

    public init(title: String? = nil, timezone: String? = nil, entries: [Entry]) {
        self.title = title
        self.timezone = timezone
        self.entries = entries
    }

    /// The block's time zone, or `fallback` when it gave none or one that doesn't exist.
    public func timeZone(fallback: TimeZone = .current) -> TimeZone {
        timezone.flatMap(TimeZone.init(identifier:)) ?? fallback
    }

    /// Whether the block named a time zone this system doesn't know.
    public var hasUnknownTimeZone: Bool {
        guard let timezone else { return false }
        return TimeZone(identifier: timezone) == nil
    }

    // MARK: Parsing

    public static func parse(_ code: String) -> Result<ChatCronSpec, ChatVisualizationError> {
        if !ChatRichBlockJSON.looksLikeJSON(code) { return parseCrontab(code) }
        switch ChatRichBlockJSON.object(code, kind: .cron) {
        case .failure(let error): return .failure(error)
        case .success(let obj):
            let entries = (obj["entries"]?.arrayVal ?? []).compactMap { item -> Entry? in
                if let schedule = item.trimmedString { return Entry(schedule: schedule) }
                guard let e = item.objectVal, let schedule = ChatRichBlockJSON.string(e, "schedule", "expression", "cron") else { return nil }
                return Entry(
                    schedule: schedule,
                    label: ChatRichBlockJSON.string(e, "label", "name"),
                    command: ChatRichBlockJSON.string(e, "command")
                )
            }
            guard !entries.isEmpty else {
                return .failure(ChatVisualizationError("A cron block needs entries, each with a schedule."))
            }
            return .success(ChatCronSpec(
                title: ChatRichBlockJSON.string(obj, "title"),
                timezone: ChatRichBlockJSON.string(obj, "timezone", "timeZone", "tz"),
                entries: entries
            ))
        }
    }

    /// Crontab lines: five fields or a macro, then the command. Blank lines, `#` comments and
    /// `NAME=value` settings are skipped, except `CRON_TZ=` and `TZ=`, which set the time zone.
    private static func parseCrontab(_ code: String) -> Result<ChatCronSpec, ChatVisualizationError> {
        var entries: [Entry] = []
        var timezone: String?
        for raw in EngText.lines(code) {
            let line = raw.trimmingCharacters(in: .whitespaces)
            guard !line.isEmpty, !line.hasPrefix("#") else { continue }
            if let m = line.wholeMatch(of: /([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)/) {
                if m.1 == "CRON_TZ" || m.1 == "TZ" {
                    let value = m.2.trimmingCharacters(in: CharacterSet(charactersIn: "\"' "))
                    if !value.isEmpty { timezone = value }
                }
                continue
            }
            let tokens = line.split(whereSeparator: \.isWhitespace)
            let fieldCount = tokens.first?.hasPrefix("@") == true ? 1 : min(5, tokens.count)
            let schedule = tokens.prefix(fieldCount).joined(separator: " ")
            let command = tokens.dropFirst(fieldCount).joined(separator: " ")
            entries.append(Entry(schedule: schedule, command: command.isEmpty ? nil : command))
        }
        guard !entries.isEmpty else {
            return .failure(ChatVisualizationError("A cron block needs at least one schedule line."))
        }
        return .success(ChatCronSpec(timezone: timezone, entries: entries))
    }

    // MARK: Formatting

    /// "in 12 min", "in 3 h", "in 2 d", from `now`.
    public static func relativeText(from now: Date, to date: Date) -> String {
        let seconds = date.timeIntervalSince(now)
        if seconds < 60 { return "in under a minute" }
        let minutes = Int((seconds / 60).rounded(.up))
        if minutes < 60 { return "in \(minutes) min" }
        let hours = Int((seconds / 3600).rounded())
        if hours < 24 { return "in \(hours) h" }
        let days = Int((seconds / 86_400).rounded())
        if days < 45 { return "in \(days) d" }
        return "in \(Int((Double(days) / 30.44).rounded())) mo"
    }

    /// "Tue Dec 1, 03:00" in `timeZone`, with the year when it isn't `now`'s.
    public static func absoluteText(_ date: Date, timeZone: TimeZone, now: Date) -> String {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        formatter.dateFormat = sameYear ? "EEE MMM d, HH:mm" : "EEE MMM d yyyy, HH:mm"
        return formatter.string(from: date)
    }

    // MARK: Fallback

    public var markdownFallback: String {
        var out: [String] = []
        if let title { out.append("**\(title)**") }
        if let timezone { out.append("Times in \(timezone).") }
        out.append(entries.map { entry in
            var line = "- "
            if let label = entry.label { line += "**\(label)**: " }
            line += "`\(entry.schedule)`"
            if let description = entry.description { line += ": \(description)" }
            if let error = entry.error { line += " (\(error))" }
            if let command = entry.command { line += "\n  `\(command)`" }
            return line
        }.joined(separator: "\n"))
        return out.joined(separator: "\n\n")
    }
}

// MARK: - Schedule

extension ChatCronSpec {
    /// A parsed five-field schedule (or `@reboot`).
    public struct Schedule: Sendable, Equatable, Hashable {
        public var minutes: [Int]
        public var hours: [Int]
        public var daysOfMonth: [Int]
        public var months: [Int]
        /// 0 is Sunday; a written 7 is folded into 0.
        public var daysOfWeek: [Int]
        /// Whether each field was written starting with `*`. Vixie cron reads these: a day
        /// matches either day field when both are restricted, both of them otherwise; and a job
        /// with `*` in its minute or hour field isn't moved by a DST change.
        public var minuteStar: Bool
        public var hourStar: Bool
        public var domStar: Bool
        public var dowStar: Bool
        public var isReboot: Bool

        static let macros: [String: String] = [
            "@yearly": "0 0 1 1 *",
            "@annually": "0 0 1 1 *",
            "@monthly": "0 0 1 * *",
            "@weekly": "0 0 * * 0",
            "@daily": "0 0 * * *",
            "@midnight": "0 0 * * *",
            "@hourly": "0 * * * *",
        ]

        static let monthNames = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"]
        static let dayNames = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"]

        public static func parse(_ text: String) -> Result<Schedule, ChatVisualizationError> {
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.lowercased() == "@reboot" {
                return .success(Schedule(minutes: [], hours: [], daysOfMonth: [], months: [], daysOfWeek: [], minuteStar: false, hourStar: false, domStar: false, dowStar: false, isReboot: true))
            }
            var expression = trimmed
            if trimmed.hasPrefix("@") {
                guard let expanded = macros[trimmed.lowercased()] else {
                    return .failure(ChatVisualizationError("\(trimmed) isn't a cron macro (use @hourly, @daily, @weekly, @monthly, @yearly or @reboot)."))
                }
                expression = expanded
            }
            let fields = expression.split(whereSeparator: \.isWhitespace).map(String.init)
            guard fields.count == 5 else {
                return .failure(ChatVisualizationError("A cron schedule has five fields (minute hour day month weekday); this one has \(fields.count)."))
            }
            do {
                let minutes = try values(fields[0], name: "minute", bounds: 0 ... 59, names: [])
                let hours = try values(fields[1], name: "hour", bounds: 0 ... 23, names: [])
                let doms = try values(fields[2], name: "day of the month", bounds: 1 ... 31, names: [])
                let months = try values(fields[3], name: "month", bounds: 1 ... 12, names: monthNames, firstName: 1)
                let weekdays = try values(fields[4], name: "day of the week", bounds: 0 ... 7, names: dayNames, firstName: 0)
                let dows = Array(Set(weekdays.map { $0 % 7 })).sorted()
                return .success(Schedule(
                    minutes: minutes,
                    hours: hours,
                    daysOfMonth: doms,
                    months: months,
                    daysOfWeek: dows,
                    minuteStar: fields[0].hasPrefix("*"),
                    hourStar: fields[1].hasPrefix("*"),
                    domStar: fields[2].hasPrefix("*"),
                    dowStar: fields[4].hasPrefix("*"),
                    isReboot: false
                ))
            } catch let error as ChatVisualizationError {
                return .failure(error)
            } catch {
                return .failure(ChatVisualizationError("This cron schedule couldn't be read."))
            }
        }

        /// One field's values, sorted: `*`, `5`, `1,15`, `9-17`, `*/15`, `1-30/2`, `5/10`, names.
        private static func values(_ field: String, name: String, bounds: ClosedRange<Int>, names: [String], firstName: Int = 0) throws -> [Int] {
            func number(_ token: Substring) throws -> Int {
                if let n = Int(token) {
                    guard bounds.contains(n) else {
                        throw ChatVisualizationError("\(n) is outside the \(name) field's \(bounds.lowerBound)–\(bounds.upperBound).")
                    }
                    return n
                }
                if let i = names.firstIndex(of: token.uppercased()) { return i + firstName }
                throw ChatVisualizationError("Can't read \"\(token)\" in the \(name) field.")
            }
            var out = Set<Int>()
            for part in field.split(separator: ",", omittingEmptySubsequences: false) {
                let pieces = part.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false)
                var step = 1
                if pieces.count == 2 {
                    guard let s = Int(pieces[1]), s > 0 else {
                        throw ChatVisualizationError("Can't read the step \"\(pieces[1])\" in the \(name) field.")
                    }
                    step = s
                }
                let base = pieces[0]
                var low: Int
                var high: Int
                if base == "*" {
                    low = bounds.lowerBound
                    high = bounds.upperBound
                    // `*` in the weekday field is Sunday to Saturday once; 7 only repeats Sunday.
                    if name == "day of the week" { high = 6 }
                } else if let dash = base.firstIndex(of: "-"), dash != base.startIndex {
                    low = try number(base[..<dash])
                    high = try number(base[base.index(after: dash)...])
                    guard low <= high else {
                        throw ChatVisualizationError("The \(name) range \(base) runs backwards.")
                    }
                } else {
                    guard !base.isEmpty else { throw ChatVisualizationError("The \(name) field has an empty item.") }
                    low = try number(base)
                    high = pieces.count == 2 ? bounds.upperBound : low
                }
                for v in stride(from: low, through: high, by: step) { out.insert(v) }
            }
            return out.sorted()
        }

        // MARK: Matching

        /// Vixie's day rule: when both day fields are restricted, either one matching is enough.
        func dayMatches(day: Int, weekday: Int) -> Bool {
            let dom = daysOfMonth.contains(day)
            let dow = daysOfWeek.contains(weekday)
            return domStar || dowStar ? dom && dow : dom || dow
        }

        /// The next `count` run times after `now` in `timeZone`. Across a DST change it follows
        /// Vixie cron: in the hour that's skipped, a job at a fixed time runs when the clock
        /// jumps and one with `*` in its minute or hour field simply skips it; in the hour that
        /// repeats, a fixed-time job runs once and a `*` job runs in both.
        public func nextRuns(after now: Date, count: Int, timeZone: TimeZone) -> [Date] {
            guard !isReboot, count > 0, !minutes.isEmpty, !hours.isEmpty else { return [] }
            var calendar = Calendar(identifier: .gregorian)
            calendar.timeZone = timeZone
            let fixedTime = !minuteStar && !hourStar
            var results: [Date] = []
            let start = calendar.dateComponents([.year, .month, .day], from: now)
            guard var noon = calendar.date(from: DateComponents(year: start.year, month: start.month, day: start.day, hour: 12)) else { return [] }
            // Eight years covers every Feb 29 and weekday combination; a schedule that never
            // matches (Feb 30) gives up there.
            for _ in 0 ..< 366 * 8 {
                let day = calendar.dateComponents([.year, .month, .day, .weekday], from: noon)
                if let y = day.year, let mo = day.month, let d = day.day, let wd = day.weekday,
                   months.contains(mo), dayMatches(day: d, weekday: wd - 1) {
                    let dayStart = calendar.startOfDay(for: noon)
                    let isDSTDay = calendar.timeZone.nextDaylightSavingTimeTransition(after: dayStart.addingTimeInterval(-1))
                        .map { $0 < dayStart.addingTimeInterval(26 * 3600) } ?? false
                    if isDSTDay {
                        // A gap or a repeated hour can reorder or merge times: build the day whole.
                        var instants: [Date] = []
                        for h in hours {
                            for mi in minutes {
                                instants += occurrences(year: y, month: mo, day: d, hour: h, minute: mi, calendar: calendar, fixedTime: fixedTime)
                            }
                        }
                        for instant in Set(instants).sorted() where instant > now && instant != results.last {
                            results.append(instant)
                            if results.count == count { return results }
                        }
                    } else {
                        // Any other day's times are in order, each an hour's start plus its
                        // minutes, so the walk stops at the `count`th without building the rest.
                        for h in hours {
                            guard let hourStart = calendar.date(from: DateComponents(year: y, month: mo, day: d, hour: h)) else { continue }
                            for mi in minutes {
                                let instant = hourStart.addingTimeInterval(TimeInterval(mi * 60))
                                guard instant > now else { continue }
                                results.append(instant)
                                if results.count == count { return results }
                            }
                        }
                    }
                }
                guard let next = calendar.date(byAdding: .day, value: 1, to: noon) else { break }
                noon = next
            }
            return results
        }

        /// The instants a local wall-clock time names: none or one in a DST gap (see
        /// `nextRuns`), two in the repeated hour, one otherwise.
        private func occurrences(year: Int, month: Int, day: Int, hour: Int, minute: Int, calendar: Calendar, fixedTime: Bool) -> [Date] {
            let wanted = DateComponents(year: year, month: month, day: day, hour: hour, minute: minute)
            func isWanted(_ date: Date) -> Bool {
                let c = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: date)
                return c.year == year && c.month == month && c.day == day && c.hour == hour && c.minute == minute
            }
            guard let date = calendar.date(from: wanted), isWanted(date) else {
                guard fixedTime,
                      let dayStart = calendar.date(from: DateComponents(year: year, month: month, day: day)),
                      let jump = calendar.timeZone.nextDaylightSavingTimeTransition(after: dayStart)
                else { return [] }
                return [jump]
            }
            let tz = calendar.timeZone
            let before = tz.secondsFromGMT(for: date.addingTimeInterval(-3 * 3600))
            let after = tz.secondsFromGMT(for: date.addingTimeInterval(3 * 3600))
            guard before != after else { return [date] }
            let shift = TimeInterval(abs(before - after))
            let twins = [date.addingTimeInterval(-shift), date, date.addingTimeInterval(shift)].filter(isWanted)
            return fixedTime ? Array(twins.prefix(1)) : twins
        }

        // MARK: Description

        private enum Shape: Equatable {
            case all
            case single(Int)
            case range(Int, Int)
            /// `start, start + step, … end`; `fullCycle` when it runs the whole field (`*/15`).
            case step(start: Int, step: Int, end: Int, fullCycle: Bool)
            case list([Int])
        }

        private static func shape(_ values: [Int], domain: ClosedRange<Int>) -> Shape {
            guard let first = values.first, let last = values.last else { return .list([]) }
            if values.count == domain.count { return .all }
            if values.count == 1 { return .single(first) }
            if last - first == values.count - 1 { return .range(first, last) }
            let step = values[1] - values[0]
            if values.count >= 3, step > 1, zip(values, values.dropFirst()).allSatisfy({ $1 - $0 == step }) {
                let full = first < domain.lowerBound + step && last + step > domain.upperBound
                return .step(start: first, step: step, end: last, fullCycle: full)
            }
            return .list(values)
        }

        private static func time(_ h: Int, _ m: Int) -> String {
            String(format: "%02d:%02d", h, m)
        }

        private static func ordinal(_ n: Int) -> String {
            let suffix: String
            switch (n % 10, n % 100) {
            case (_, 11 ... 13): suffix = "th"
            case (1, _): suffix = "st"
            case (2, _): suffix = "nd"
            case (3, _): suffix = "rd"
            default: suffix = "th"
            }
            return "\(n)\(suffix)"
        }

        private static func weekdayName(_ d: Int) -> String {
            ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][d % 7]
        }

        private static func monthName(_ m: Int) -> String {
            ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][(m - 1) % 12]
        }

        /// The schedule in plain English: "At 03:00 every day", "Every 15 minutes from 09:00 to
        /// 17:59, Monday through Friday". Correct first; it falls back to listing values rather
        /// than guess at a nicer phrase.
        public var description: String {
            if isReboot { return "At startup" }
            let (timePhrase, isFixed) = timeDescription
            var text = timePhrase
            let monthShape = Self.shape(months, domain: 1 ... 12)
            // With both day fields written without `*`, either one matching is enough (see
            // `dayMatches`), so one that covers its whole range (`1-31`, `0-6`) means every day.
            let everyDay = !domStar && !dowStar && (daysOfMonth.count == 31 || daysOfWeek.count == 7)
            let domRestricted = !everyDay && daysOfMonth.count < 31
            let dowRestricted = !everyDay && daysOfWeek.count < 7
            var monthDone = false
            if domRestricted, dowRestricted {
                let link = !domStar && !dowStar ? " or " : ", only "
                text += " on " + domPhrase + link + dowPhrase(leadingOn: true)
            } else if domRestricted {
                text += " on " + domPhrase + " of " + (monthShape == .all ? "every month" : monthPhrase(monthShape))
                monthDone = true
            } else if dowRestricted {
                if case .range(let a, let b) = Self.shape(daysOfWeek, domain: 0 ... 6), b - a >= 2 {
                    text += ", \(Self.weekdayName(a)) through \(Self.weekdayName(b))"
                } else {
                    text += " " + dowPhrase(leadingOn: true)
                }
            } else if isFixed {
                text += " every day"
            }
            if !monthDone, monthShape != .all {
                if case .range(let a, let b) = monthShape {
                    text += " from \(Self.monthName(a)) through \(Self.monthName(b))"
                } else {
                    text += " in " + monthPhrase(monthShape)
                }
            }
            return text
        }

        /// The time of day, and whether it names fixed times (so "every day" reads after it).
        private var timeDescription: (String, Bool) {
            let m = Self.shape(minutes, domain: 0 ... 59)
            let h = Self.shape(hours, domain: 0 ... 23)
            // A handful of times reads best listed, unless the minutes repeat all hour (`*/10`).
            let repeatsAllHour = if case .step(_, _, _, true) = m { true } else { false }
            if m != .all, h != .all, !repeatsAllHour, minutes.count * hours.count <= 6 {
                return ("At " + EngText.list(hours.flatMap { hh in minutes.map { Self.time(hh, $0) } }), true)
            }
            switch m {
            case .all:
                return ("Every minute" + hourQualifier(h), false)
            case .step(let start, let step, _, true):
                let base = start == 0 ? "Every \(step) minutes" : "Every \(step) minutes from minute \(start)"
                return (base + hourQualifier(h), false)
            case .single(let mm):
                switch h {
                case .all:
                    return (mm == 0 ? "Every hour" : "At \(mm) minutes past every hour", false)
                case .range(let a, let b):
                    return ("Every hour from \(Self.time(a, mm)) to \(Self.time(b, mm))", false)
                case .step(let start, let step, let end, let full):
                    if full {
                        return ("Every \(step) hours" + (start == 0 && mm == 0 ? "" : ", starting at \(Self.time(start, mm))"), false)
                    }
                    return ("Every \(step) hours from \(Self.time(start, mm)) to \(Self.time(end, mm))", false)
                default:
                    return ("At " + EngText.list(hours.map { Self.time($0, mm) }), true)
                }
            default:
                let qualifier = h == .all ? " past every hour" : hourQualifier(h)
                return ("At " + minutePhrase(m) + qualifier, false)
            }
        }

        private func minutePhrase(_ shape: Shape) -> String {
            switch shape {
            case .range(let a, let b): return "minutes \(a) through \(b)"
            case .step(let start, let step, let end, _): return "every \(step) minutes from minute \(start) through \(end)"
            default: return (minutes.count == 1 ? "minute " : "minutes ") + EngText.list(minutes.map(String.init))
            }
        }

        private func hourQualifier(_ shape: Shape) -> String {
            switch shape {
            case .all: return ""
            case .single(let h): return " from \(Self.time(h, 0)) to \(Self.time(h, 59))"
            case .range(let a, let b): return " from \(Self.time(a, 0)) to \(Self.time(b, 59))"
            case .step(0, let step, _, true): return " during every \(Self.ordinal(step)) hour"
            default: return " during the " + EngText.list(hours.map { Self.time($0, 0) }) + " hours"
            }
        }

        private var domPhrase: String {
            switch Self.shape(daysOfMonth, domain: 1 ... 31) {
            case .single(let d): return "day \(d)"
            case .range(let a, let b): return "days \(a) through \(b)"
            case .step(let start, let step, let end, _): return "every \(Self.ordinal(step)) day from day \(start) through \(end)"
            default: return "days " + EngText.list(daysOfMonth.map(String.init))
            }
        }

        private func dowPhrase(leadingOn: Bool) -> String {
            if case .range(let a, let b) = Self.shape(daysOfWeek, domain: 0 ... 6), b - a >= 2 {
                return "\(Self.weekdayName(a)) through \(Self.weekdayName(b))"
            }
            return (leadingOn ? "on " : "") + EngText.list(daysOfWeek.map(Self.weekdayName))
        }

        private func monthPhrase(_ shape: Shape) -> String {
            if case .range(let a, let b) = shape { return "\(Self.monthName(a)) through \(Self.monthName(b))" }
            return EngText.list(months.map(Self.monthName))
        }
    }
}
