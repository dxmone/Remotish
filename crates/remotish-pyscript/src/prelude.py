# Remotish: crt-skript-API:ts objektmodell (`crt`) för kompatibla Python-skript.
#
# Körs i ett eget namnrum före användarskriptet. De inbyggda funktionerna
# `_n_*` och variablerna `_script_*` injiceras från Rust. Allt som skript-API:t
# exponerar globalt (crt, ScriptError, BUTTON_*, ICON_*, ID*) installeras i
# `builtins` så att det syns i skriptet och i moduler det importerar.
# Flikindex är 0-baserade internt och 1-baserade mot skriptet.

import builtins as _builtins
import os as _os
import sys as _sys


class ScriptError(Exception):
    """Fel som crt-skript-API:t kastar."""


# --- Konstanter (samma värden som crt-skript-API:t / Win32 MessageBox) ------
_CONSTANTS = dict(
    BUTTON_OK=0, BUTTON_CANCEL=1, BUTTON_ABORTRETRYIGNORE=2,
    BUTTON_YESNOCANCEL=3, BUTTON_YESNO=4, BUTTON_RETRYCANCEL=5,
    ICON_STOP=16, ICON_QUESTION=32, ICON_WARN=48, ICON_INFO=64,
    DEFBUTTON1=0, DEFBUTTON2=256, DEFBUTTON3=512,
    IDOK=1, IDCANCEL=2, IDABORT=3, IDRETRY=4, IDIGNORE=5, IDYES=6, IDNO=7,
)


def _timeout_ms(timeout, milliseconds=False):
    # Tidsgräns i sekunder (eller ms med bMilliseconds), 0 = för evigt.
    if timeout is None:
        return 0
    t = float(timeout)
    if t <= 0:
        return 0
    ms = t if milliseconds else t * 1000.0
    return max(1, int(ms))


def _text(value):
    if isinstance(value, (bytes, bytearray)):
        return bytes(value).decode("latin-1")
    return str(value)


def _split_wait_args(args):
    """Tolkar (lista, [timeout], [ci], [ms]) eller (s1, s2, ..., [timeout], ...)."""
    args = list(args)
    if args and isinstance(args[0], (list, tuple)):
        strings = [_text(s) for s in args[0]]
        rest = args[1:]
    else:
        strings = []
        while args and isinstance(args[0], (str, bytes, bytearray)):
            strings.append(_text(args.pop(0)))
        rest = args
    timeout = rest[0] if len(rest) > 0 else 0
    ci = rest[1] if len(rest) > 1 else None
    ms = bool(rest[2]) if len(rest) > 2 else False
    return strings, timeout, ci, ms


def _ci_flag(ci):
    return -1 if ci is None else (1 if ci else 0)


# --- Övriga delar av objektmodellen via värdens `ext` ------------------------
_LIST = "\x01L"


def _ext_arg(v):
    if isinstance(v, (list, tuple)):
        return _LIST + "\x00".join(_text(x) for x in v)
    if isinstance(v, bool):
        return "1" if v else "0"
    return _text(v)


def _ext(tab, name, *args):
    err, kind, value = _n_ext(-1 if tab is None else int(tab), name, [_ext_arg(a) for a in args])
    if err:
        raise ScriptError(err)
    if kind == 1:
        return value == "1"
    if kind == 2:
        return int(value)
    if kind == 3:
        return value
    if kind == 4:
        return value.split("\x00") if value else []
    return None


# Virtuella tangenter för Screen.SendKeys (VB SendKeys-syntax).
_KEYS = {
    "ENTER": "\r", "TAB": "\t", "ESC": "\x1b", "ESCAPE": "\x1b",
    "BS": "\x08", "BKSP": "\x08", "BACKSPACE": "\x08",
    "DEL": "\x1b[3~", "DELETE": "\x1b[3~", "INS": "\x1b[2~", "INSERT": "\x1b[2~",
    "UP": "\x1b[A", "DOWN": "\x1b[B", "RIGHT": "\x1b[C", "LEFT": "\x1b[D",
    "HOME": "\x1b[H", "END": "\x1b[F", "PGUP": "\x1b[5~", "PGDN": "\x1b[6~",
    "F1": "\x1bOP", "F2": "\x1bOQ", "F3": "\x1bOR", "F4": "\x1bOS",
    "F5": "\x1b[15~", "F6": "\x1b[17~", "F7": "\x1b[18~", "F8": "\x1b[19~",
    "F9": "\x1b[20~", "F10": "\x1b[21~", "F11": "\x1b[23~", "F12": "\x1b[24~",
}


def _translate_keys(keys):
    out = []
    i = 0
    ctrl = False
    while i < len(keys):
        c = keys[i]
        tok = None
        if c == "{":
            end = keys.find("}", i + 2)
            if end < 0:
                tok = c
                i += 1
            else:
                name = keys[i + 1:end]
                i = end + 1
                parts = name.split(" ")
                key = parts[0]
                count = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 1
                tok = _KEYS.get(key.upper(), key if len(key) == 1 else "") * count
        elif c == "~":
            tok = "\r"
            i += 1
        elif c == "^":
            ctrl = True
            i += 1
            continue
        elif c in "+%":
            # Shift/Alt saknar motsvarighet i en byteström; ignoreras.
            i += 1
            continue
        else:
            tok = c
            i += 1
        if ctrl and len(tok) == 1 and tok.isalpha():
            tok = chr(ord(tok.upper()) - 64)
        ctrl = False
        out.append(tok)
    return "".join(out)


class _Screen(object):
    """Screen-objekt kopplat till en flik (eller aktiv flik)."""

    def __init__(self, tab_fn):
        object.__setattr__(self, "_tab", tab_fn)

    # -- utdata --
    def Send(self, text, bSendToScreenOnly=False):
        if bSendToScreenOnly:
            _n_print_screen(self._tab(), _text(text))
        else:
            _n_send(self._tab(), _text(text))

    def SendKeys(self, keys):
        _n_send(self._tab(), _translate_keys(_text(keys)))

    def SendSpecial(self, name):
        err = _n_send_special(self._tab(), str(name))
        if err:
            raise ScriptError(err)

    # -- väntan --
    def WaitForString(self, *args):
        strings, timeout, ci, ms = _split_wait_args(args)
        status, idx, _ = self._wait(strings[:1], timeout, ci, ms)
        return status == 0

    def WaitForStrings(self, *args):
        strings, timeout, ci, ms = _split_wait_args(args)
        status, idx, _ = self._wait(strings, timeout, ci, ms)
        return idx if status == 0 else 0

    def ReadString(self, *args):
        strings, timeout, ci, ms = _split_wait_args(args)
        status, idx, text = self._wait(strings, timeout, ci, ms)
        return text if status == 0 else ""

    def _wait(self, strings, timeout, ci, ms):
        tab = self._tab()
        r = _n_wait(tab, strings, _timeout_ms(timeout, ms), _ci_flag(ci))
        if r[0] == 2:
            raise ScriptError("Screen: Session is not connected")
        return r

    def WaitForCursor(self, timeout=0, bMilliseconds=False):
        return _n_wait_cursor(self._tab(), _timeout_ms(timeout, bMilliseconds))

    def WaitForKey(self, timeout=0, bMilliseconds=False):
        # Tangentbordsinmatning till skript stöds inte; vänta ut tidsgränsen.
        ms = _timeout_ms(timeout, bMilliseconds)
        if ms > 0:
            _n_sleep(ms)
        return False

    # -- skärminnehåll --
    def _lines(self):
        rows = _n_rows(self._tab())
        cols = _n_cols(self._tab())
        lines = _n_screen_text(self._tab()).split("\n")
        lines = [l.rstrip("\r") for l in lines]
        lines += [""] * max(0, rows - len(lines))
        return [l[:cols].ljust(cols) for l in lines[:max(rows, 1)]], cols

    def _region(self, row1, col1, row2, col2):
        lines, cols = self._lines()
        r1, r2 = max(1, int(row1)), min(len(lines), int(row2))
        c1, c2 = max(1, int(col1)), min(cols, int(col2))
        out = []
        for r in range(r1, r2 + 1):
            out.append(lines[r - 1][c1 - 1:c2])
        return out

    def Get(self, row1, col1, row2, col2):
        return "".join(self._region(row1, col1, row2, col2))

    def Get2(self, row1, col1, row2, col2):
        return "\r\n".join(self._region(row1, col1, row2, col2))

    def Clear(self):
        _n_send_special(self._tab(), "MENU_CLEAR_SCREEN")

    def Print(self):
        # Skriver ut skärmen (aktiv skrivare).
        _ext(self._tab(), "Screen.Print")

    @property
    def CurrentRow(self):
        return _n_cursor_row(self._tab())

    @property
    def CurrentColumn(self):
        return _n_cursor_col(self._tab())

    @property
    def Rows(self):
        return _n_rows(self._tab())

    @property
    def Columns(self):
        return _n_cols(self._tab())

    @property
    def Selection(self):
        return _n_selection(self._tab())

    @property
    def MatchIndex(self):
        return _n_match_index(self._tab())

    def _flag(name):
        return property(lambda self: _n_get_flag(self._tab(), name),
                        lambda self, v: _n_set_flag(self._tab(), name, bool(v)))

    Synchronous = _flag("Synchronous")
    IgnoreCase = _flag("IgnoreCase")
    IgnoreEscape = _flag("IgnoreEscape")
    del _flag


class _Session(object):
    """Session-objekt. `owner` är en Tab (bunden) eller None (aktiv flik)."""

    def __init__(self, owner):
        self._owner = owner

    def _tab(self):
        return self._owner._idx if self._owner is not None else _n_active_tab()

    @property
    def Connected(self):
        return _n_connected(self._tab())

    def _connect(self, args, tab):
        r = _n_connect(_text(args), tab)
        if r < 0:
            raise ScriptError(_n_last_error() or "Connection failed")
        return r

    def Connect(self, args="", waitForConnect=True, timeout=None, bAsync=False):
        r = self._connect(args, self._tab())
        if self._owner is not None:
            self._owner._idx = r

    def ConnectInTab(self, args="", waitForConnect=True, timeout=None, bAsync=False):
        return Tab(self._connect(args, -1))

    def Disconnect(self):
        _n_disconnect(self._tab())

    def Log(self, start, append=False, raw=False):
        err = _n_set_logging(self._tab(), bool(start), bool(append), bool(raw))
        if err:
            raise ScriptError(err)

    def LogUsingSessionOptions(self):
        self.Log(True, True)

    @property
    def Logging(self):
        return _n_logging(self._tab())

    @property
    def LogFileName(self):
        return _n_log_file(self._tab())

    @LogFileName.setter
    def LogFileName(self, value):
        _n_set_log_file(self._tab(), str(value))

    @property
    def RemoteAddress(self):
        return _n_remote_address(self._tab())

    @property
    def RemotePort(self):
        return _ext(self._tab(), "Session.RemotePort")

    @property
    def LocalAddress(self):
        return _ext(self._tab(), "Session.LocalAddress")

    @property
    def Path(self):
        return _ext(self._tab(), "Session.Path")

    @property
    def Label(self):
        return _ext(self._tab(), "Session.Label")

    @property
    def Locked(self):
        return _ext(self._tab(), "Session.Locked")

    def Lock(self, password, lockAllSessionsWithSamePassword=False):
        _ext(self._tab(), "Session.Lock", password, bool(lockAllSessionsWithSamePassword))

    def Unlock(self, password):
        _ext(self._tab(), "Session.Unlock", password)

    def SetStatusText(self, text):
        _ext(self._tab(), "Session.SetStatusText", text)

    def Print(self):
        _ext(self._tab(), "Session.Print")

    @property
    def Config(self):
        return SessionConfiguration(None, self._tab())


class SessionConfiguration(object):
    """SessionConfiguration: GetOption/SetOption/Save/ConnectInTab med skript-API:ts
    alternativnamn (som i sessionens .ini-fil)."""

    def __init__(self, name, tab=None):
        self._name = name
        self._tab = tab
        self._pending = []

    def _pairs(self):
        out = []
        for k, v in self._pending:
            out.append(k)
            out.append(v)
        return out

    def GetOption(self, name):
        for k, v in reversed(self._pending):
            if k.lower() == str(name).lower():
                return v
        return _ext(self._tab, "Config.Get", self._name or "", name)

    def SetOption(self, name, value):
        self._pending.append((str(name), value))

    def Save(self):
        _ext(self._tab, "Config.Save", self._name or "", *self._pairs())
        self._pending = []

    def ConnectInTab(self):
        return Tab(_ext(self._tab, "Config.Connect", self._name or "", *self._pairs()))


class Tab(object):
    """Tab-objekt (index 1-baserat mot skriptet)."""

    def __init__(self, idx):
        self._idx = idx
        self.Screen = _Screen(lambda: self._idx)
        self.Session = _Session(self)

    @property
    def Index(self):
        return self._idx + 1

    @property
    def Caption(self):
        return _n_caption(self._idx)

    @Caption.setter
    def Caption(self, value):
        _ext(self._idx, "Tab.SetCaption", value)

    def Activate(self):
        _n_activate(self._idx)

    def Clone(self):
        return Tab(_ext(self._idx, "Tab.Clone"))

    def Close(self):
        _ext(self._idx, "Tab.Close")

    def ConnectSftp(self):
        return Tab(_ext(self._idx, "Tab.ConnectSftp"))

    def ResetCaption(self):
        _ext(self._idx, "Tab.ResetCaption")

    def __eq__(self, other):
        return isinstance(other, Tab) and other._idx == self._idx

    def __hash__(self):
        return hash(self._idx)


class _Dialog(object):
    def MessageBox(self, message, title="", buttons=0):
        return _n_message_box(str(message), str(title), int(buttons))

    def Prompt(self, message, title="", default="", isPassword=False):
        return _n_prompt(str(message), str(title), str(default), bool(isPassword))

    def FileOpenDialog(self, title="", buttonLabel="", defaultFilename="", filter=""):
        return _n_file_dialog(str(title), str(buttonLabel), str(defaultFilename), str(filter))

    def FileSaveDialog(self, title="", filter="", defaultFilename=""):
        return _ext(None, "Dialog.FileSaveDialog", title, defaultFilename, filter) or ""


class _CommandWindow(object):
    """CommandWindow: kommandofönstret i gränssnittet."""

    def _prop(name):
        return property(lambda self: _ext(None, "CommandWindow.Get", name),
                        lambda self, v: _ext(None, "CommandWindow.Set", name, v))

    Text = _prop("Text")
    Visible = _prop("Visible")
    SendToAllSessions = _prop("SendToAllSessions")
    SendToAllSessons = SendToAllSessions  # felstavningen som kompatibla skript kan använda
    SendCharactersImmediately = _prop("SendCharactersImmediately")
    del _prop

    def Send(self):
        _ext(None, "CommandWindow.Send")


class _FileTransfer(object):
    """FileTransfer: X/Ymodem och Kermit på den aktiva fliken samt nedladdningsmappen."""

    @property
    def DownloadFolder(self):
        return _ext(None, "FileTransfer", "DownloadFolder")

    @DownloadFolder.setter
    def DownloadFolder(self, value):
        _ext(None, "FileTransfer", "SetDownloadFolder", value)

    @property
    def ZmodemUploadAscii(self):
        return _ext(None, "FileTransfer", "ZmodemUploadAscii")

    @ZmodemUploadAscii.setter
    def ZmodemUploadAscii(self, value):
        _ext(None, "FileTransfer", "SetZmodemUploadAscii", bool(value))

    def AddToUploadList(self, path):
        _ext(None, "FileTransfer", "AddToUploadList", path)

    def ClearUploadList(self):
        _ext(None, "FileTransfer", "ClearUploadList")

    def SendXmodem(self, path):
        _ext(None, "FileTransfer", "SendXmodem", path)

    def ReceiveXmodem(self, path):
        _ext(None, "FileTransfer", "ReceiveXmodem", path)

    def SendYmodem(self, path=""):
        _ext(None, "FileTransfer", "SendYmodem", path)

    def ReceiveYmodem(self):
        _ext(None, "FileTransfer", "ReceiveYmodem")

    def SendKermit(self, path=""):
        _ext(None, "FileTransfer", "SendKermit", path)

    def ReceiveKermit(self):
        _ext(None, "FileTransfer", "ReceiveKermit")


class _Clipboard(object):
    CF_TEXT = "CF_TEXT"
    CF_OEMTEXT = "CF_OEMTEXT"
    CF_UNICODETEXT = "CF_UNICODETEXT"
    VDS_TEXT = "VDS_TEXT"
    DEFAULTFORMAT = "CF_TEXT"

    def __init__(self):
        self.Format = "CF_TEXT"

    @property
    def Text(self):
        return _n_clipboard_get()

    @Text.setter
    def Text(self, value):
        _n_clipboard_set(str(value))


class _Arguments(object):
    def __init__(self, args):
        self._args = list(args)

    @property
    def Count(self):
        return len(self._args)

    def GetArg(self, i):
        return self._args[int(i)]

    def __len__(self):
        return len(self._args)

    def __getitem__(self, i):
        return self._args[i]

    def __iter__(self):
        return iter(self._args)


class _Window(object):
    """Window: appens huvudfönster (rubrik, läge 0-3, aktivt) via värden."""

    @property
    def Caption(self):
        return _ext(None, "Window.Get", "Caption")

    @Caption.setter
    def Caption(self, value):
        _ext(None, "Window.SetCaption", value)

    @property
    def State(self):
        return _ext(None, "Window.Get", "State")

    @property
    def Active(self):
        return _ext(None, "Window.Get", "Active")

    def Show(self, state):
        state = int(state)
        if state < 0 or state > 3:
            raise ScriptError("Window.Show: ogiltigt läge %d (0–3)" % state)
        _ext(None, "Window.Show", str(state))

    def Activate(self):
        _ext(None, "Window.Activate")


class _GlobalConfiguration(object):
    """GlobalConfiguration (crt.Config): globala alternativ med namnen i Global.ini."""

    @property
    def Config(self):
        return self

    def GetOption(self, name):
        return _ext(None, "GlobalConfig.Get", name)

    def SetOption(self, name, value):
        _ext(None, "GlobalConfig.Set", name, value)

    def Save(self):
        _ext(None, "GlobalConfig.Save")


# --- VRALib (fristående SSH-objekt i skript-API:t) --------------------------
def _vra_conv(v):
    if isinstance(v, tuple) and len(v) == 2 and v[0] == "\x01DATE":
        import datetime
        return datetime.datetime.fromtimestamp(v[1])
    if isinstance(v, tuple) and len(v) == 2 and isinstance(v[1], str):
        return _VraObject(v[0], v[1])
    if isinstance(v, tuple):
        return tuple(_vra_conv(x) for x in v)
    if isinstance(v, list):
        return [_vra_conv(x) for x in v]
    return v


def _vra_arg(a):
    if isinstance(a, _VraObject):
        return "\x01VRA%d" % a._h
    if hasattr(a, "timestamp") and hasattr(a, "year"):
        return "\x01DATE%r" % a.timestamp()
    return a


def _vra_result(r):
    err, value = r
    if err:
        raise ScriptError(err)
    return _vra_conv(value)


class _VraObject(object):
    """Ett VRALib-objekt (Connection, IRemoteExecute, ITextStream ...); medlemmarna är
    skiftlägesokänsliga som i COM."""

    def __init__(self, handle, kind):
        props, methods = _n_vra_members(handle)
        object.__setattr__(self, "_h", handle)
        object.__setattr__(self, "_kind", kind)
        object.__setattr__(self, "_props", dict((p.lower(), p) for p in props))
        object.__setattr__(self, "_methods", dict((m.lower(), m) for m in methods))

    def __getattr__(self, name):
        key = name.lower()
        if key in self._methods:
            real = self._methods[key]
            h = self._h

            def call(*args):
                args = [_vra_arg(a) for a in args]
                return _vra_result(_n_vra_call(h, real, args, False))
            return call
        if key in self._props:
            return _vra_result(_n_vra_call(self._h, self._props[key], [], False))
        raise AttributeError("%s har ingen medlem %s" % (self._kind, name))

    def __setattr__(self, name, value):
        key = name.lower()
        if key in self._props:
            _vra_result(_n_vra_call(self._h, self._props[key], [_vra_arg(value)], True))
            return
        raise AttributeError("%s har ingen egenskap %s" % (self._kind, name))

    def __repr__(self):
        return "<VRALib.%s>" % self._kind


def _dispatch(progid, *args, **kwargs):
    return _vra_result(_n_vra_create(str(progid)))


# win32com.client.Dispatch("VRALib.Connection") som med pywin32.
_win32com = type(_sys)("win32com")
_win32com_client = type(_sys)("win32com.client")
_win32com_client.Dispatch = _dispatch
_win32com_client.DispatchEx = _dispatch
_win32com.client = _win32com_client
_sys.modules.setdefault("win32com", _win32com)
_sys.modules.setdefault("win32com.client", _win32com_client)


class _Crt(object):
    def __init__(self):
        self.Screen = _Screen(_n_active_tab)
        self.Session = _Session(None)
        self.Dialog = _Dialog()
        self.Clipboard = _Clipboard()
        self.Arguments = _Arguments(_script_args)
        self.Window = _Window()
        self.CommandWindow = _CommandWindow()
        self.Config = _GlobalConfiguration()
        self.FileTransfer = _FileTransfer()
        self.ScriptFullName = _script_path
        self.Version = _crt_version
        self._script_tab = Tab(_script_tab)

    @property
    def ActivePrinter(self):
        return _ext(None, "crt.ActivePrinter")

    @ActivePrinter.setter
    def ActivePrinter(self, value):
        _ext(None, "crt.ActivePrinter", value)

    def OpenSessionConfiguration(self, name=""):
        cfg = SessionConfiguration(str(name))
        # Kontrollera att sessionen finns (annars kastas ett fel).
        if name:
            _ext(None, "Config.Get", str(name), "Protocol Name")
        return cfg

    def Sleep(self, ms):
        _n_sleep(float(ms))

    def GetTabCount(self):
        return _n_tab_count()

    def GetTab(self, index):
        index = int(index)
        if index < 1 or index > _n_tab_count():
            raise ScriptError("GetTab: invalid tab index %d" % index)
        return Tab(index - 1)

    def GetActiveTab(self):
        return Tab(_n_active_tab())

    def GetScriptTab(self):
        return self._script_tab

    def GetLastError(self):
        return 1 if _n_last_error() else 0

    def GetLastErrorMessage(self):
        return _n_last_error()

    def ClearLastError(self):
        _n_set_last_error("")

    def Quit(self):
        _n_quit()
        raise SystemExit(0)


# --- stdout/stderr till värdens logg -----------------------------------------
class _HostOutput(object):
    def __init__(self):
        self._pending = ""
        self.encoding = "utf-8"

    def write(self, s):
        self._pending += str(s)
        while "\n" in self._pending:
            line, self._pending = self._pending.split("\n", 1)
            _n_log(line)
        return len(s)

    def flush(self):
        if self._pending:
            _n_log(self._pending)
            self._pending = ""

    def isatty(self):
        return False


_out = _HostOutput()
_sys.stdout = _out
_sys.stderr = _out


def _flush_output():
    _out.flush()


def _exit_ok(exc):
    code = exc.args[0] if exc.args else None
    return code is None or code == 0


# --- os-anpassningar ----------------------------------------------------------
def _startfile(path, operation=None, *args, **kwargs):
    # Skript får aldrig starta processer direkt; värden avgör.
    _n_open_path(_os.fspath(path))


_os.startfile = _startfile

if _script_env:
    _env = dict(_os.environ)
    for _k, _v in _script_env:
        _env[_k] = _v
        if _k.upper() == "USERPROFILE" and "HOME" not in dict(_script_env):
            _env["HOME"] = _v
    _os.environ = _env

_sys.argv = [_script_path] + list(_script_args)

# --- installera globalt -------------------------------------------------------
crt = _Crt()
_builtins.crt = crt
_builtins.ScriptError = ScriptError
for _k, _v in _CONSTANTS.items():
    setattr(_builtins, _k, _v)
