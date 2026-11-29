import AppKit
import WebKit
import XCTest
@testable import VesperCore

@MainActor
final class BrowserCoPilotDOMTests: XCTestCase {
    private var window: NSWindow?
    private var webView: WKWebView?

    override func tearDown() async throws {
        webView?.navigationDelegate = nil
        webView = nil
        window?.orderOut(nil)
        window = nil
        try await super.tearDown()
    }

    private func loadHTML(_ html: String, size: CGSize = CGSize(width: 1200, height: 800)) async throws -> WKWebView {
        _ = NSApplication.shared
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        let v = WKWebView(frame: CGRect(origin: .zero, size: size), configuration: config)
        let w = NSWindow(
            contentRect: NSRect(x: -20000, y: -20000, width: size.width, height: size.height),
            styleMask: .borderless,
            backing: .buffered,
            defer: false
        )
        w.contentView = v
        window = w
        webView = v

        let loaded = expectation(description: "html loaded")
        let delegate = CoPilotTestNavDelegate { loaded.fulfill() }
        v.navigationDelegate = delegate
        v.loadHTMLString(html, baseURL: URL(string: "https://www.dndbeyond.com/homebrew/creations/create-magic-item/create"))
        await fulfillment(of: [loaded], timeout: 15)
        withExtendedLifetime(delegate) {}
        return v
    }

    private func observe(_ v: WKWebView, maxElements: Int = 80) async throws -> BrowserCoPilotObserveOutput {
        let js = BrowserCoPilotLogic.observeJavaScript(maxElements: maxElements)
        let evaluated = try await v.evaluateJavaScript(js) as? String
        let raw = try XCTUnwrap(evaluated)
        return try JSONDecoder().decode(BrowserCoPilotObserveOutput.self, from: Data(raw.utf8))
    }

    private func act(
        _ v: WKWebView,
        kind: String,
        markId: Int? = nil,
        text: String? = nil,
        value: String? = nil,
        submit: Bool = false,
        deltaY: Int? = nil
    ) async throws -> BrowserCoPilotActionOutput {
        let js = BrowserCoPilotLogic.executeActionJavaScript(
            kind: kind,
            markId: markId,
            text: text,
            value: value,
            submit: submit,
            deltaY: deltaY
        )
        let evaluated = try await v.evaluateJavaScript(js) as? String
        let raw = try XCTUnwrap(evaluated)
        return try JSONDecoder().decode(BrowserCoPilotActionOutput.self, from: Data(raw.utf8))
    }

    // MARK: - Bug #1: Select2 v3 mousedown dropdown, detached overlay & direct select fallback

    func testSelect2V3ClickOpensDropdownFiltersOnKeyupSelectsOnMouseupAndSupportsDirectSelect() async throws {
        let html = """
        <!doctype html><html><head><style>
          body { margin: 20px; font-family: sans-serif; }
          .select2-offscreen {
            clip: rect(0 0 0 0) !important; width: 1px !important; height: 1px !important;
            border: 0 !important; margin: 0 !important; padding: 0 !important;
            overflow: hidden !important; position: absolute !important; left: 0; top: 0;
          }
          .select2-container { display: inline-block; width: 260px; position: relative; }
          .select2-choice { display: block; height: 32px; line-height: 32px; border: 1px solid #888; padding: 0 8px; }
          #select2-drop {
            display: none; position: fixed; top: 80px; left: 20px; width: 260px;
            background: #fff; border: 1px solid #333; z-index: 9999;
          }
          .select2-input { width: 240px; height: 26px; margin: 4px; }
          .select2-results { list-style: none; margin: 0; padding: 0; }
          .select2-result-label { padding: 6px 8px; cursor: pointer; }
        </style></head><body>
          <label for="field-modifier-type">Modifier Type</label>
          <div id="s2id_field-modifier-type" class="select2-container">
            <a href="javascript:void(0)" class="select2-choice">
              <span class="select2-chosen" id="chosen-text">Select a Modifier Type...</span>
            </a>
            <input class="select2-focusser select2-offscreen" type="text" id="s2id_autogen1">
          </div>
          <select id="field-modifier-type" class="select2-offscreen" tabindex="-1">
            <option value="">Select a Modifier Type...</option>
            <option value="1">Bonus</option>
            <option value="2">Damage</option>
            <option value="3">Resistance</option>
          </select>

          <div id="select2-drop" class="select2-drop">
            <div class="select2-search"><input type="text" class="select2-input" id="s2-search"></div>
            <ul class="select2-results" id="s2-results">
              <li class="select2-result select2-result-unselectable"><div class="select2-result-label">Combat</div></li>
              <li class="select2-result select2-result-selectable" data-val="1"><div class="select2-result-label">Bonus</div></li>
              <li class="select2-result select2-result-selectable" data-val="2"><div class="select2-result-label">Damage</div></li>
              <li class="select2-result select2-result-selectable" data-val="3"><div class="select2-result-label">Resistance</div></li>
            </ul>
          </div>

          <script>
            window.__events = [];
            window.__changeCount = 0;
            const sel = document.getElementById('field-modifier-type');
            const choice = document.querySelector('.select2-choice');
            const drop = document.getElementById('select2-drop');
            const chosen = document.getElementById('chosen-text');
            const search = document.getElementById('s2-search');

            sel.addEventListener('change', () => {
              window.__changeCount++;
              const opt = sel.options[sel.selectedIndex];
              chosen.textContent = opt ? opt.text : '';
            });

            // Select2 v3 opens on mousedown (button 0, which 1) and suppresses click.
            choice.addEventListener('mousedown', (e) => {
              window.__events.push('choice:mousedown:' + e.button + ':' + e.which);
              if (e.button === 0 && (e.which === 1 || e.which === undefined)) {
                e.preventDefault();
                drop.style.display = 'block';
                search.focus();
              }
            });
            choice.addEventListener('click', (e) => {
              window.__events.push('choice:click');
              e.preventDefault();
              e.stopPropagation();
            });

            // Select2 v3 filters on keyup.
            search.addEventListener('keyup', () => {
              const q = search.value.trim().toLowerCase();
              for (const li of document.querySelectorAll('#s2-results li.select2-result-selectable')) {
                li.style.display = li.textContent.toLowerCase().includes(q) ? '' : 'none';
              }
            });

            // Select2 v3 selects an option on mouseup.
            document.getElementById('s2-results').addEventListener('mouseup', (e) => {
              const li = e.target.closest('li.select2-result-selectable');
              if (!li) return;
              window.__events.push('result:mouseup:' + li.dataset.val);
              sel.value = li.dataset.val;
              sel.dispatchEvent(new Event('change', { bubbles: true }));
              drop.style.display = 'none';
            });
          </script>
        </body></html>
        """
        let v = try await loadHTML(html)

        let obs1 = try await observe(v, maxElements: 80)
        // Hidden .select2-offscreen focusser and <select> must NOT be tagged.
        XCTAssertFalse(obs1.elements.contains(where: { $0.tag == "input" }))
        let choiceEl = try XCTUnwrap(obs1.elements.first(where: { $0.tag == "a" && $0.label.contains("Modifier Type") || $0.label.contains("Select a Modifier Type") }))

        // 1. Clicking .select2-choice must fire mousedown and open #select2-drop.
        let clickRes = try await act(v, kind: "click", markId: choiceEl.id)
        XCTAssertTrue(clickRes.ok, "click failed: \(clickRes.error)")
        let dropVisible = try await v.evaluateJavaScript("getComputedStyle(document.getElementById('select2-drop')).display") as? String
        XCTAssertEqual(dropVisible, "block", "Select2 v3 dropdown did not open on click")

        // 2. Observing with #select2-drop open must tag .select2-input and selectable .select2-result-label items (not unselectable group header).
        let obs2 = try await observe(v, maxElements: 80)
        let searchEl = try XCTUnwrap(obs2.elements.first(where: { $0.tag == "input" }))
        XCTAssertTrue(obs2.elements.contains(where: { $0.label == "Bonus" }))
        XCTAssertFalse(obs2.elements.contains(where: { $0.label == "Combat" }), "Unselectable optgroup label should not be tagged")

        // 3. Typing into .select2-input must dispatch keyup so results filter to Damage.
        let typeRes = try await act(v, kind: "type", markId: searchEl.id, text: "Dam")
        XCTAssertTrue(typeRes.ok, "type failed: \(typeRes.error)")
        let obs3 = try await observe(v, maxElements: 80)
        let damageOpt = try XCTUnwrap(obs3.elements.first(where: { $0.label == "Damage" }))
        XCTAssertFalse(obs3.elements.contains(where: { $0.label == "Bonus" }), "Filtered-out option should not remain visible")

        // 4. Clicking the filtered option must fire mouseup and select Damage.
        let pickRes = try await act(v, kind: "click", markId: damageOpt.id)
        XCTAssertTrue(pickRes.ok)
        let selectedVal = try await v.evaluateJavaScript("document.getElementById('field-modifier-type').value") as? String
        XCTAssertEqual(selectedVal, "2")

        // 5. Direct action="select" on the Select2 choice wrapper must also select via the underlying <select>.
        let obs4 = try await observe(v, maxElements: 80)
        let choiceAgain = try XCTUnwrap(obs4.elements.first(where: { $0.tag == "a" }))
        let directSel = try await act(v, kind: "select", markId: choiceAgain.id, value: "Resistance")
        XCTAssertTrue(directSel.ok, "direct select on Select2 failed: \(directSel.error)")
        let finalVal = try await v.evaluateJavaScript("document.getElementById('field-modifier-type').value") as? String
        XCTAssertEqual(finalVal, "3")
    }

    // MARK: - Bug #2: Visually hidden checkboxes behind styled <label> elements

    func testHiddenCheckboxesBehindStyledLabelsAreTaggedAndToggleable() async throws {
        let html = """
        <!doctype html><html><head><style>
          body { margin: 20px; font-family: sans-serif; }
          .visually-hidden { opacity: 0; position: absolute; width: 0; height: 0; }
          .display-none { display: none; }
          label { display: inline-block; padding: 6px 12px; border: 1px solid #ccc; cursor: pointer; }
        </style></head><body>
          <form>
            <div>
              <input type="checkbox" id="cb-attune" class="visually-hidden">
              <label for="cb-attune">Requires Attunement</label>
            </div>
            <div>
              <label>
                <input type="checkbox" id="cb-charges" class="display-none">
                <span>Has Charges</span>
              </label>
            </div>
            <div>
              <input type="file" id="hidden-file" class="display-none">
              <label for="hidden-file">Upload Item Image</label>
            </div>
          </form>
        </body></html>
        """
        let v = try await loadHTML(html)

        let obs1 = try await observe(v, maxElements: 80)
        let attuneEl = try XCTUnwrap(obs1.elements.first(where: { $0.label.contains("Requires Attunement") }), "Requires Attunement label not tagged")
        let chargesEl = try XCTUnwrap(obs1.elements.first(where: { $0.label.contains("Has Charges") }), "Has Charges label not tagged")
        XCTAssertEqual(attuneEl.type, "checkbox")
        XCTAssertEqual(attuneEl.role, "checkbox")
        XCTAssertEqual(attuneEl.checked, false)
        XCTAssertEqual(chargesEl.type, "checkbox")
        XCTAssertEqual(chargesEl.checked, false)

        // File upload label MUST preserve file_upload gating so it never bypasses human approval!
        let uploadEl = try XCTUnwrap(obs1.elements.first(where: { $0.label.contains("Upload Item Image") }))
        XCTAssertEqual(uploadEl.gatedReason, "file_upload")

        let toggle1 = try await act(v, kind: "click", markId: attuneEl.id)
        XCTAssertTrue(toggle1.ok)
        let toggle2 = try await act(v, kind: "click", markId: chargesEl.id)
        XCTAssertTrue(toggle2.ok)

        let attuneChecked = try await v.evaluateJavaScript("document.getElementById('cb-attune').checked") as? Bool
        let chargesChecked = try await v.evaluateJavaScript("document.getElementById('cb-charges').checked") as? Bool
        XCTAssertEqual(attuneChecked, true)
        XCTAssertEqual(chargesChecked, true)

        let obs2 = try await observe(v, maxElements: 80)
        XCTAssertEqual(obs2.elements.first(where: { $0.label.contains("Requires Attunement") })?.checked, true)
        XCTAssertEqual(obs2.elements.first(where: { $0.label.contains("Has Charges") })?.checked, true)
    }

    // MARK: - Bug #3: Non-semantic collapsible accordion headers

    func testNonSemanticAccordionHeadersAreTaggedOnceAndExpandOnClick() async throws {
        let html = """
        <!doctype html><html><head><style>
          body { margin: 20px; font-family: sans-serif; }
          .acc-header { cursor: pointer; padding: 10px 14px; background: #eee; margin-bottom: 6px; }
          .acc-body { display: none; padding: 10px; }
          .acc-body.open { display: block; }
        </style></head><body>
          <div class="acc-section">
            <div class="acc-header" id="hdr-basic">
              <div class="acc-title">BASIC INFORMATION</div>
              <span class="chevron">v</span>
            </div>
            <div class="acc-body" id="body-basic">
              <input type="text" id="item-weight" placeholder="Weight (lb)">
            </div>
          </div>
          <div class="acc-section">
            <div class="acc-header" id="hdr-additional">
              <h3>ADDITIONAL INFORMATION</h3>
            </div>
            <div class="acc-body" id="body-additional">
              <input type="text" id="item-notes" placeholder="Additional Notes">
            </div>
          </div>
          <script>
            document.getElementById('hdr-basic').addEventListener('click', () => {
              document.getElementById('body-basic').classList.toggle('open');
            });
            document.getElementById('hdr-additional').addEventListener('click', () => {
              document.getElementById('body-additional').classList.toggle('open');
            });
          </script>
        </body></html>
        """
        let v = try await loadHTML(html)

        let obs1 = try await observe(v, maxElements: 80)
        let basicMatches = obs1.elements.filter { $0.label.contains("BASIC INFORMATION") }
        let addMatches = obs1.elements.filter { $0.label.contains("ADDITIONAL INFORMATION") }
        XCTAssertEqual(basicMatches.count, 1, "BASIC INFORMATION header should be tagged exactly once, got \(basicMatches)")
        XCTAssertEqual(addMatches.count, 1, "ADDITIONAL INFORMATION header should be tagged exactly once, got \(addMatches)")
        XCTAssertFalse(obs1.elements.contains(where: { $0.placeholder == "Weight (lb)" }))

        let basicHeader = try XCTUnwrap(basicMatches.first)
        let clickBasic = try await act(v, kind: "click", markId: basicHeader.id)
        XCTAssertTrue(clickBasic.ok)

        let obs2 = try await observe(v, maxElements: 80)
        XCTAssertTrue(obs2.elements.contains(where: { $0.placeholder == "Weight (lb)" }), "Weight input should be tagged after expanding accordion")
    }

    // MARK: - Bug #4: Hidden nav filtering + modal & main form prioritization over toolbar/chrome

    func testHiddenNavItemsExcludedAndActiveModalPlusFormPrioritizedOverToolbar() async throws {
        var hiddenNavLinks = ""
        for i in 1...15 {
            hiddenNavLinks += "<a href=\"/hidden-opacity/\(i)\">Hidden Opacity \(i)</a>"
        }
        var collapsedLinks = ""
        for i in 1...15 {
            collapsedLinks += "<a href=\"/collapsed/\(i)\">Collapsed Nav \(i)</a>"
        }
        var toolbarButtons = ""
        for i in 1...50 {
            toolbarButtons += "<button type=\"button\" title=\"Format \(i)\">F\(i)</button>"
        }

        let html = """
        <!doctype html><html><head><style>
          body { margin: 0; font-family: sans-serif; }
          header { height: 48px; background: #111; color: #fff; position: relative; }
          header a { color: #fff; display: inline-block; padding: 8px; }
          .submenu-opacity { opacity: 0; pointer-events: none; position: absolute; top: 48px; left: 0; }
          .submenu-collapsed { max-height: 0; height: 0; overflow: hidden; }
          .tox-toolbar { display: flex; flex-wrap: wrap; gap: 2px; padding: 4px; background: #f3f3f3; }
          .tox-toolbar button { width: 28px; height: 24px; font-size: 10px; }
          .tox-dialog {
            position: fixed; top: 120px; left: 200px; width: 420px; padding: 16px;
            background: #fff; border: 2px solid #000; z-index: 5000;
          }
        </style></head><body>
          <header>
            <nav>
              <a href="/play">PLAY D&amp;D</a>
              <div class="submenu-opacity">\(hiddenNavLinks)</div>
              <div class="submenu-collapsed">\(collapsedLinks)</div>
            </nav>
          </header>
          <main>
            <form id="magic-item-form">
              <label for="item-name">Name</label>
              <input type="text" id="item-name" placeholder="Item Name">
              <div class="tox-toolbar" role="toolbar">\(toolbarButtons)</div>
              <input type="submit" value="CREATE MAGIC ITEM">
            </form>
          </main>
          <div class="tox-dialog" role="dialog" aria-modal="true">
            <label for="source-html">Source Code</label>
            <textarea id="source-html" style="width: 380px; height: 100px;"></textarea>
            <button type="button">Ok</button>
            <button type="button">Cancel</button>
          </div>
        </body></html>
        """
        let v = try await loadHTML(html)

        // Tight budget of 20 elements despite 30 hidden nav links + 50 toolbar buttons!
        let obs = try await observe(v, maxElements: 20)
        XCTAssertEqual(obs.elements.count, 20)
        XCTAssertFalse(obs.elements.contains(where: { $0.label.contains("Hidden Opacity") }), "opacity:0 submenu links must be filtered out")
        XCTAssertFalse(obs.elements.contains(where: { $0.label.contains("Collapsed Nav") }), "overflow:hidden height:0 submenu links must be filtered out")

        // Active modal controls MUST come first (lowest IDs).
        let sourceArea = try XCTUnwrap(obs.elements.first(where: { $0.tag == "textarea" }), "Modal textarea must be tagged")
        let okBtn = try XCTUnwrap(obs.elements.first(where: { $0.label == "Ok" }), "Modal Ok button must be tagged")
        let cancelBtn = try XCTUnwrap(obs.elements.first(where: { $0.label == "Cancel" }), "Modal Cancel button must be tagged")
        XCTAssertLessThanOrEqual(sourceArea.id, 3)
        XCTAssertLessThanOrEqual(okBtn.id, 3)
        XCTAssertLessThanOrEqual(cancelBtn.id, 3)

        // Main form input and submit button (with caption from input[type=submit].value!) MUST be prioritized ahead of the 50 toolbar buttons.
        let nameInput = try XCTUnwrap(obs.elements.first(where: { $0.placeholder == "Item Name" }), "Main form input must be tagged")
        let submitBtn = try XCTUnwrap(obs.elements.first(where: { $0.label == "CREATE MAGIC ITEM" }), "Submit input value caption must be extracted and prioritized")
        XCTAssertEqual(submitBtn.gatedReason, "form_submit")
        XCTAssertLessThan(nameInput.id, 10)
        XCTAssertLessThan(submitBtn.id, 10)
    }

    // MARK: - Additional Discovered Bugs: Sensitive <label>, Instant Scroll, Same-Origin Iframe, Enter preventDefault

    func testSensitiveLabelRefusalInstantScrollSameOriginIframeAndEnterPreventDefault() async throws {
        let html = """
        <!doctype html><html><head><style>
          body { margin: 20px; height: 2400px; font-family: sans-serif; }
          iframe { width: 400px; height: 120px; border: 1px solid #999; }
        </style></head><body>
          <form id="f">
            <label for="f1">Credit Card Number</label>
            <input type="text" id="f1">
            <label for="f2">Search Box</label>
            <input type="text" id="f2">
          </form>
          <iframe id="editor-frame" srcdoc="<!doctype html><html><body><div id='mce-body' contenteditable='true' style='min-height:60px'>Initial</div></body></html>"></iframe>
          <script>
            window.__formSubmits = 0;
            document.getElementById('f').addEventListener('submit', (e) => {
              e.preventDefault();
              window.__formSubmits++;
            });
            document.getElementById('f2').addEventListener('keydown', (e) => {
              if (e.key === 'Enter') e.preventDefault();
            });
          </script>
        </body></html>
        """
        let v = try await loadHTML(html)
        // Wait briefly for srcdoc iframe to finish loading.
        try await Task.sleep(for: .milliseconds(150))

        let obs = try await observe(v, maxElements: 80)

        // 1. Sensitive input detected via associated <label> must be refused even in executeActionJavaScript.
        let cardInput = try XCTUnwrap(obs.elements.first(where: { $0.label == "Credit Card Number" }))
        XCTAssertTrue(cardInput.sensitive)
        let cardType = try await act(v, kind: "type", markId: cardInput.id, text: "4111")
        XCTAssertFalse(cardType.ok, "executeActionJavaScript must refuse typing into input labeled Credit Card Number")

        // 2. Typing with submit=true must NOT force form.requestSubmit() if Enter keydown called preventDefault().
        let searchInput = try XCTUnwrap(obs.elements.first(where: { $0.label == "Search Box" }))
        let searchRes = try await act(v, kind: "type", markId: searchInput.id, text: "sword", submit: true)
        XCTAssertTrue(searchRes.ok)
        let submits = try await v.evaluateJavaScript("window.__formSubmits") as? Int
        XCTAssertEqual(submits, 0, "Should respect preventDefault() on Enter keydown instead of forcing form submit")

        // 3. Same-origin iframe contenteditable body must be tagged and typable.
        let editorEl = try XCTUnwrap(obs.elements.first(where: { $0.label == "Initial" }), "Same-origin iframe contenteditable should be tagged")
        let editorRes = try await act(v, kind: "type", markId: editorEl.id, text: "Updated lore")
        XCTAssertTrue(editorRes.ok, "Typing into same-origin iframe failed: \(editorRes.error)")
        let iframeText = try await v.evaluateJavaScript("document.getElementById('editor-frame').contentDocument.getElementById('mce-body').textContent") as? String
        XCTAssertEqual(iframeText, "Updated lore")

        // 4. Scroll must complete synchronously (instant) so window.scrollY is already updated right after act().
        let scrollRes = try await act(v, kind: "scroll", deltaY: 500)
        XCTAssertTrue(scrollRes.ok)
        let scrollY = try await v.evaluateJavaScript("Math.round(window.scrollY)") as? Int
        XCTAssertGreaterThanOrEqual(scrollY ?? 0, 450, "Scroll should finish synchronously rather than animating asynchronously")

        // 5. Subsequent observe must clear stale __vesper_som_highlight element.
        _ = try await observe(v, maxElements: 80)
        let hasStaleHighlight = try await v.evaluateJavaScript("Boolean(document.getElementById('__vesper_som_highlight'))") as? Bool
        XCTAssertEqual(hasStaleHighlight, false, "observeJavaScript should clear stale highlight ring")
    }

    func testControlledSelectSkipsDisabledOptionsAndContainerScrollFallback() async throws {
        let html = """
        <!doctype html><html><head><style>
          html, body { margin: 0; height: 100%; overflow: hidden; font-family: sans-serif; }
          #pane { height: 220px; width: 400px; overflow-y: auto; border: 1px solid #999; padding: 12px; }
          .spacer { height: 900px; }
        </style></head><body>
          <div id="pane">
            <label for="rarity">Rarity</label>
            <select id="rarity">
              <option value="common" disabled>Common (Disabled)</option>
              <option value="rare">Rare   Item</option>
              <option value="legendary">Legendary</option>
            </select>
            <div class="spacer"></div>
          </div>
          <script>
            // Simulate a React-style overridden instance .value setter on <select>.
            const sel = document.getElementById('rarity');
            window.__changes = 0;
            sel.addEventListener('change', () => window.__changes++);
            Object.defineProperty(sel, 'value', {
              configurable: true,
              get() { return Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').get.call(this); },
              set() { /* swallowed unless prototype setter is used */ }
            });
          </script>
        </body></html>
        """
        let v = try await loadHTML(html)
        let obs = try await observe(v, maxElements: 80)
        let selEl = try XCTUnwrap(obs.elements.first(where: { $0.tag == "select" }))

        // Disabled option must not match.
        let disabledRes = try await act(v, kind: "select", markId: selEl.id, value: "common")
        XCTAssertFalse(disabledRes.ok)

        // Normalized whitespace label match + native HTMLSelectElement.prototype setter must work.
        let rareRes = try await act(v, kind: "select", markId: selEl.id, value: "Rare Item")
        XCTAssertTrue(rareRes.ok, "select failed: \(rareRes.error)")
        let selectedValue = try await v.evaluateJavaScript("document.getElementById('rarity').value") as? String
        let changes = try await v.evaluateJavaScript("window.__changes") as? Int
        XCTAssertEqual(selectedValue, "rare")
        XCTAssertEqual(changes, 1)

        // Window cannot scroll (overflow: hidden), so scroll must fall back to scrolling #pane.
        let scrollRes = try await act(v, kind: "scroll", deltaY: 300)
        XCTAssertTrue(scrollRes.ok)
        let paneTop = try await v.evaluateJavaScript("Math.round(document.getElementById('pane').scrollTop)") as? Int
        XCTAssertGreaterThanOrEqual(paneTop ?? 0, 250)
    }
}

@MainActor
private final class CoPilotTestNavDelegate: NSObject, WKNavigationDelegate {
    private let done: () -> Void
    init(done: @escaping () -> Void) { self.done = done }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { done() }
}
