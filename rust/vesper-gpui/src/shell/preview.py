"""Private, network-isolated Qt WebEngine renderer. Returns PNG frames and scoped Custom App messages."""
import json
import os
import struct
import sys
import tempfile
from PyQt6.QtCore import QBuffer, QIODevice, QPoint, QTimer, Qt, QSocketNotifier
from PyQt6.QtGui import QInputMethodEvent
from PyQt6.QtWidgets import QApplication
from PyQt6.QtWebEngineCore import (QWebEnginePage, QWebEngineProfile,
                                 QWebEngineUrlRequestInterceptor)
from PyQt6.QtWebEngineWidgets import QWebEngineView
from PyQt6.QtTest import QTest


class Offline(QWebEngineUrlRequestInterceptor):
    def interceptRequest(self, info):
        if info.requestUrl().scheme() not in ("about", "data", "blob"):
            info.block(True)


class Page(QWebEnginePage):
    def chooseFiles(self, *_):
        return []

    def createWindow(self, *_):
        return None

    def javaScriptAlert(self, *_):
        pass

    def javaScriptConfirm(self, *_):
        return False

    def javaScriptPrompt(self, *_):
        return False, ""


def paint():
    if is_app:
        page.runJavaScript("window.__vesperOut?.splice(0, 32)", painted)
    else:
        painted([])


def painted(messages):
    for message in messages or []:
        if isinstance(message, str):
            raw = message.encode()
            if len(raw) <= 1024 * 1024:
                sys.stdout.buffer.write(struct.pack(">I", len(raw) | 0x80000000) + raw)

    buf = QBuffer()
    buf.open(QIODevice.OpenModeFlag.WriteOnly)
    view.grab().save(buf, "PNG")
    data = bytes(buf.data())
    sys.stdout.buffer.write(struct.pack(">I", len(data)) + data)
    sys.stdout.buffer.flush()


def command():
    line = sys.stdin.buffer.readline()
    if not line:
        app.quit()
        return
    kind, *args = json.loads(line)
    target = view.focusProxy() or view
    if is_app and kind == "signal":
        page.runJavaScript("window.__vesperHost?.postToFrame(" + json.dumps(args[0]) + ")")
    if kind == "click":
        QTest.mouseClick(target, Qt.MouseButton.LeftButton,
                         Qt.KeyboardModifier.NoModifier, QPoint(*args))
    if kind == "key":
        key = {"enter": "Return", "backspace": "Backspace", "space": "Space",
               "left": "Left", "right": "Right", "tab": "Tab", "up": "Up",
               "down": "Down", "pageup": "PageUp", "pagedown": "PageDown"}.get(args[0])
        if key:
            QTest.keyClick(target, getattr(Qt.Key, "Key_" + key))
        elif len(args[0]) == 1:
            event = QInputMethodEvent()
            event.setCommitString(args[0])
            app.sendEvent(target, event)
    QTimer.singleShot(65, paint)


with tempfile.TemporaryDirectory() as directory:
    os.environ["HOME"] = directory
    os.environ["XDG_RUNTIME_DIR"] = directory
    app = QApplication(["Vesper Preview"])
    view = QWebEngineView()
    profile = QWebEngineProfile(view)
    assert profile.isOffTheRecord()
    deny = Offline(profile)
    profile.setUrlRequestInterceptor(deny)
    profile.downloadRequested.connect(lambda item: item.cancel())
    page = Page(profile, view)
    view.setPage(page)
    view.resize(960, 600)
    view.show()
    page.renderProcessTerminated.connect(lambda *_: app.quit())
    page.loadFinished.connect(lambda ok: QTimer.singleShot(150, paint) if ok else app.quit())
    html, is_app = json.loads(sys.stdin.buffer.readline())
    if is_app:
        # Install the queue only in the trusted parent, never inside srcdoc.
        prefix, marker, rest = html.partition("frame.srcdoc = ")
        assert marker and "function postSwift(obj)" in prefix
        prefix = prefix.replace("function postSwift(obj)", """
          window.__vesperOut = [];
          window.webkit = {messageHandlers:{vesperCustomApp:{postMessage(message){
            if (window.__vesperOut.length < 64) window.__vesperOut.push(message);
          }}}};
          function postSwift(obj)""", 1)
        html = prefix + marker + rest
    page.setHtml(html)
    notifier = QSocketNotifier(0, QSocketNotifier.Type.Read)
    notifier.activated.connect(lambda *_: command())
    app.exec()
