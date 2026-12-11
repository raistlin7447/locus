"""Sampling profiler for a Windows x64 program with a pdb, such as the Rust implementation's locus.exe.

usage: python -I sampler.py [options] <exe> <args>...    (scripts\\profile.ps1 runs it on bin\\rust\\locus.exe)

Starts the program suspended, so even a run of a few milliseconds is sampled from its first instruction.
Then, every millisecond until the program exits, it suspends each thread that used CPU since the last
look, copies its registers and the top of its stack, resumes it, and walks the copy with dbghelp's
StackWalk64. It prints the share of samples in each function, by itself (self) and with what it calls
(inclusive), and with --lines the same by source line. Names and lines come from the pdb beside the exe
or where the exe says it is: no admin rights, no driver. Code outside any image (the native tier's
Cranelift code) shows as [jit] and is walked through by its frame pointers, so the helpers it calls and
the VM functions that called it still resolve.
"""
import argparse
import collections
import ctypes
import ctypes.wintypes as W
import os
import subprocess
import sys
import time

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")
dbg = ctypes.WinDLL("dbghelp", use_last_error=True)
U64 = ctypes.c_uint64
H = ctypes.c_void_p


class ADDRESS64(ctypes.Structure):
    _fields_ = [("Offset", U64), ("Segment", W.WORD), ("Mode", ctypes.c_int)]


class STACKFRAME64(ctypes.Structure):
    _fields_ = [("AddrPC", ADDRESS64), ("AddrReturn", ADDRESS64), ("AddrFrame", ADDRESS64),
                ("AddrStack", ADDRESS64), ("AddrBStore", ADDRESS64), ("FuncTableEntry", H),
                ("Params", U64 * 4), ("Far", W.BOOL), ("Virtual", W.BOOL), ("Reserved", U64 * 3),
                ("KdHelp", U64 * 24)]  # KDHELP64, with room for newer versions' fields


class SYMBOL_INFO(ctypes.Structure):
    _fields_ = [("SizeOfStruct", W.ULONG), ("TypeIndex", W.ULONG), ("Reserved", U64 * 2),
                ("Index", W.ULONG), ("Size", W.ULONG), ("ModBase", U64), ("Flags", W.ULONG),
                ("Value", U64), ("Address", U64), ("Register", W.ULONG), ("Scope", W.ULONG),
                ("Tag", W.ULONG), ("NameLen", W.ULONG), ("MaxNameLen", W.ULONG),
                ("Name", ctypes.c_char * 2048)]


class LINE64(ctypes.Structure):
    _fields_ = [("SizeOfStruct", W.DWORD), ("Key", H), ("LineNumber", W.DWORD),
                ("FileName", ctypes.c_char_p), ("Address", U64)]


class MEMORY_BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [("BaseAddress", U64), ("AllocationBase", U64), ("AllocationProtect", W.DWORD),
                ("PartitionId", W.WORD), ("RegionSize", U64), ("State", W.DWORD), ("Protect", W.DWORD),
                ("Type", W.DWORD)]


class PROCESS_BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [("ExitStatus", ctypes.c_long), ("PebBaseAddress", U64), ("AffinityMask", U64),
                ("BasePriority", ctypes.c_long), ("UniqueProcessId", U64), ("InheritedFrom", U64)]


def sig(f, res, *args):
    f.restype = res
    f.argtypes = list(args)


sig(k32.OpenProcess, H, W.DWORD, W.BOOL, W.DWORD)
sig(k32.GetThreadId, W.DWORD, H)
sig(k32.CloseHandle, W.BOOL, H)
sig(k32.SuspendThread, W.DWORD, H)
sig(k32.ResumeThread, W.DWORD, H)
sig(k32.GetThreadContext, W.BOOL, H, H)
sig(k32.QueryThreadCycleTime, W.BOOL, H, ctypes.POINTER(U64))
sig(k32.ReadProcessMemory, W.BOOL, H, U64, H, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t))
sig(k32.K32GetMappedFileNameW, W.DWORD, H, U64, W.LPWSTR, W.DWORD)
sig(k32.QueryDosDeviceW, W.DWORD, W.LPCWSTR, W.LPWSTR, W.DWORD)
sig(k32.VirtualQueryEx, ctypes.c_size_t, H, U64, ctypes.POINTER(MEMORY_BASIC_INFORMATION), ctypes.c_size_t)
sig(ntdll.NtQueryInformationProcess, ctypes.c_long, H, ctypes.c_int, H, ctypes.c_ulong, H)
sig(ntdll.NtQueryInformationThread, ctypes.c_long, H, ctypes.c_int, H, ctypes.c_ulong, H)
sig(ntdll.NtGetNextThread, ctypes.c_long, H, H, W.DWORD, W.ULONG, W.ULONG, ctypes.POINTER(H))
sig(dbg.SymSetOptions, W.DWORD, W.DWORD)
sig(dbg.SymInitialize, W.BOOL, H, ctypes.c_char_p, W.BOOL)
sig(dbg.SymLoadModuleEx, U64, H, H, ctypes.c_char_p, ctypes.c_char_p, U64, W.DWORD, H, W.DWORD)
sig(dbg.SymGetModuleBase64, U64, H, U64)
sig(dbg.SymFromAddr, W.BOOL, H, U64, ctypes.POINTER(U64), ctypes.POINTER(SYMBOL_INFO))
sig(dbg.SymGetLineFromAddr64, W.BOOL, H, U64, ctypes.POINTER(W.DWORD), ctypes.POINTER(LINE64))
READ_MEMORY = ctypes.WINFUNCTYPE(W.BOOL, H, U64, H, W.DWORD, ctypes.POINTER(W.DWORD))
sig(dbg.StackWalk64, W.BOOL, W.DWORD, H, H, ctypes.POINTER(STACKFRAME64), H, READ_MEMORY, H, H, H)
FUNCTION_TABLE_ACCESS = ctypes.cast(dbg.SymFunctionTableAccess64, H)
GET_MODULE_BASE = ctypes.cast(dbg.SymGetModuleBase64, H)

CREATE_SUSPENDED = 0x4
MEM_IMAGE = 0x1000000
THREAD_ACCESS = 0x0002 | 0x0008 | 0x0040  # suspend/resume, get context, query information
CONTEXT_FULL = 0x10000B  # AMD64: control, integer, floating point
CTX_FLAGS, CTX_RSP, CTX_RBP, CTX_RIP = 0x30, 0x98, 0xA0, 0xF8
JIT = "[jit]"
STACK_COPY = 64 * 1024  # bytes of stack copied per sample; frames beyond it are read live
IDLE_CYCLES = 50_000  # what a thread that only waited uses between samples, suspension included


def new_threads(hp, known):
    """Opens the process's threads not in known (id -> handle). A Toolhelp snapshot would take ~50 ms."""
    kept, prev = set(known.values()), None
    while True:
        h = H()
        if ntdll.NtGetNextThread(hp, prev, THREAD_ACCESS, 0, 0, ctypes.byref(h)) != 0:
            break
        if prev is not None and prev not in kept:
            k32.CloseHandle(prev)
        tid = k32.GetThreadId(h.value)
        if tid not in known:
            known[tid] = h.value
            kept.add(h.value)
        prev = h.value
    if prev is not None and prev not in kept:
        k32.CloseHandle(prev)


class Target:
    """The profiled process: its handle, symbols, and which addresses are in an image (exe or dll)."""

    def __init__(self, hp, exe):
        self.hp = hp
        self.regions = []  # (start, end, is_image), from VirtualQueryEx
        # The sampled thread's stack from rsp up, copied while it was suspended: the walk reads it here,
        # after the thread runs on, so the thread is stopped only for the copy.
        self.stack = ctypes.create_string_buffer(STACK_COPY)
        self.stack_lo = self.stack_len = 0
        self.pages = {}  # page number -> copy of a read-only page of an image, or None
        self.modules = {}  # base -> file name
        self.read_memory = READ_MEMORY(self._read_memory)
        dbg.SymSetOptions(0x2 | 0x4 | 0x10)  # undecorated names, deferred loads, line numbers
        # Two dbghelp sessions. The walk uses one on the process handle, so dbghelp reads unwind tables from
        # the process and keeps its modules in step with the loader's list. Names and lines come from one
        # on a pseudo handle, which keeps every image loaded into it after the process has exited.
        self.sym = 0x10C05
        self.exe_base = self.image_base()
        for h in (hp, self.sym):
            if not dbg.SymInitialize(h, os.path.dirname(exe).encode(), False):
                sys.exit(f"sampler: SymInitialize failed ({ctypes.get_last_error()})")
        self.load(exe, self.exe_base)

    def image_base(self):
        pbi = PROCESS_BASIC_INFORMATION()
        ntdll.NtQueryInformationProcess(self.hp, 0, ctypes.byref(pbi), ctypes.sizeof(pbi), None)
        return self.read_live(pbi.PebBaseAddress + 0x10, 8) or 0  # PEB.ImageBaseAddress

    def stack_base(self, ht):
        """The top of a thread's stack: TEB.NtTib.StackBase, the TEB from THREAD_BASIC_INFORMATION."""
        tbi = (U64 * 6)()
        if ntdll.NtQueryInformationThread(ht, 0, tbi, ctypes.sizeof(tbi), None) != 0:
            return 0
        return self.read_live(tbi[1] + 8, 8) or 0

    def copy_stack(self, rsp, base):
        """Copies the stack from rsp up (at most STACK_COPY bytes); call it while the thread is suspended."""
        n = min(base - rsp, STACK_COPY) if base > rsp else 0
        got = ctypes.c_size_t()
        if n and k32.ReadProcessMemory(self.hp, rsp, self.stack, n, ctypes.byref(got)):
            self.stack_lo, self.stack_len = rsp, got.value
        else:
            self.stack_lo = self.stack_len = 0

    def _read_memory(self, hp, addr, buf, size, nread):
        off = addr - self.stack_lo
        page, poff = addr >> 12, addr & 0xFFF
        if 0 <= off and off + size <= self.stack_len:
            ctypes.memmove(buf, ctypes.addressof(self.stack) + off, size)
            got = size
        elif poff + size <= 0x1000 and (self.pages[page] if page in self.pages else self.copy_page(page)):
            # Code and unwind tables, which dbghelp reads a byte or a few at a time.
            ctypes.memmove(buf, ctypes.addressof(self.pages[page]) + poff, size)
            got = size
        else:
            n = ctypes.c_size_t()
            if not k32.ReadProcessMemory(self.hp, addr, buf, size, ctypes.byref(n)):
                return False
            got = n.value
        if nread:
            nread[0] = got
        return True

    def copy_page(self, page):
        """A copy of a page of an image's code or read-only data, which do not change; else None."""
        addr, buf = page << 12, None
        mbi = MEMORY_BASIC_INFORMATION()
        if (self.in_image(addr) and k32.VirtualQueryEx(self.hp, addr, ctypes.byref(mbi), ctypes.sizeof(mbi))
                and mbi.Protect & 0xFF in (0x02, 0x10, 0x20)):  # read-only, execute, execute-read
            buf = ctypes.create_string_buffer(0x1000)
            if not k32.ReadProcessMemory(self.hp, addr, buf, 0x1000, None):
                buf = None
        self.pages[page] = buf
        return buf

    def read(self, addr):
        """8 bytes at addr, from the stack copy or the image page cache where they are there."""
        v = U64()
        if self._read_memory(None, addr, ctypes.addressof(v), 8, None):
            return v.value
        return None

    def read_live(self, addr, size):
        v = U64()
        if k32.ReadProcessMemory(self.hp, addr, ctypes.byref(v), size, None):
            return v.value
        return None

    def in_image(self, addr):
        """Whether addr is in a loaded image, which dbghelp can unwind; else it is JIT code (or junk)."""
        for start, end, img in self.regions:
            if start <= addr < end:
                return img
        mbi = MEMORY_BASIC_INFORMATION()
        if not k32.VirtualQueryEx(self.hp, addr, ctypes.byref(mbi), ctypes.sizeof(mbi)):
            return False
        img = mbi.Type == MEM_IMAGE
        if mbi.State != 0x10000:  # MEM_FREE could be a dll later
            self.regions.append((mbi.BaseAddress, mbi.BaseAddress + mbi.RegionSize, img))
        if img and not dbg.SymGetModuleBase64(self.sym, addr):
            self.load_module(addr, mbi.AllocationBase)
        return img

    def load_module(self, addr, base):
        """Tells dbghelp about a dll mapped since the last look, from the file mapped there: the loader's
        module list, which SymRefreshModuleList reads, is not there yet while the process starts."""
        buf = ctypes.create_unicode_buffer(1024)
        if not k32.K32GetMappedFileNameW(self.hp, addr, buf, 1024):
            return
        path = buf.value  # \Device\HarddiskVolumeN\...: put the drive letter back
        for drive in "CDEFGHIJKLMNOPQRSTUVWXYZ":
            dev = ctypes.create_unicode_buffer(1024)
            if k32.QueryDosDeviceW(f"{drive}:", dev, 1024) and path.startswith(dev.value + "\\"):
                path = f"{drive}:{path[len(dev.value):]}"
                break
        self.load(path, base)

    def load(self, path, base):
        # With no size, dbghelp guesses one that can overlap the next image, which then unloads this one.
        lfanew = self.read_live(base + 0x3C, 4)
        size = self.read_live(base + lfanew + 0x50, 4) if lfanew else 0  # OptionalHeader.SizeOfImage
        for h in (self.hp, self.sym):
            dbg.SymLoadModuleEx(h, None, path.encode(), None, base, size, None, 0)
        self.modules[base] = os.path.basename(path)

    def walk(self, ht, ctx, depth):
        """Return addresses from the innermost frame out; images unwound by dbghelp, JIT code by rbp."""
        frames = []
        while len(frames) < depth:
            sf = STACKFRAME64()
            for f, off in ((sf.AddrPC, CTX_RIP), (sf.AddrStack, CTX_RSP), (sf.AddrFrame, CTX_RBP)):
                f.Offset = U64.from_address(ctx + off).value
                f.Mode = 3  # flat
            jit = False
            while len(frames) < depth:
                if not dbg.StackWalk64(0x8664, self.hp, ht, ctypes.byref(sf), ctx, self.read_memory,
                                       FUNCTION_TABLE_ACCESS, GET_MODULE_BASE, None):
                    return frames
                pc = sf.AddrPC.Offset
                if pc == 0:
                    return frames
                frames.append(pc)
                if not self.in_image(pc):
                    jit = True
                    break
            if not jit:
                return frames
            # dbghelp has no unwind data for JIT code; Cranelift keeps rbp as a frame pointer.
            rbp = U64.from_address(ctx + CTX_RBP).value
            while len(frames) < depth:
                ret, up = self.read(rbp + 8), self.read(rbp)
                if not ret or up is None:
                    return frames
                if self.in_image(ret):  # up is the caller's rbp, whether or not it is a frame pointer
                    U64.from_address(ctx + CTX_RIP).value = ret
                    U64.from_address(ctx + CTX_RSP).value = rbp + 16
                    U64.from_address(ctx + CTX_RBP).value = up
                    break  # back to dbghelp, whose first frame is ret
                if not rbp < up < rbp + (1 << 30):
                    return frames
                frames.append(ret)
                rbp = up
        return frames

    def name(self, addr):
        if not self.in_image(addr):
            return JIT
        si = SYMBOL_INFO()
        si.SizeOfStruct = 88  # sizeof(SYMBOL_INFO) without the name buffer
        si.MaxNameLen = SYMBOL_INFO.Name.size - 1
        if dbg.SymFromAddr(self.sym, addr, ctypes.byref(U64()), ctypes.byref(si)):
            return si.Name.decode(errors="replace")
        base = dbg.SymGetModuleBase64(self.sym, addr)
        return f"{self.modules.get(base, '?')}+{addr - base:#x}"

    def line(self, addr):
        ln = LINE64()
        ln.SizeOfStruct = ctypes.sizeof(ln)
        if self.in_image(addr) and dbg.SymGetLineFromAddr64(self.sym, addr, ctypes.byref(W.DWORD()),
                                                              ctypes.byref(ln)):
            path = ln.FileName.decode(errors="replace").replace("\\", "/").split("/")
            return f"{'/'.join(path[-2:])}:{ln.LineNumber}"
        return None


def sample(argv, interval, depth):
    """Runs argv under the sampler; returns the target, a Counter of stacks, the seconds and exit code."""
    exe = os.path.abspath(argv[0])
    if not os.path.exists(exe) and os.path.exists(exe + ".exe"):
        exe += ".exe"
    proc = subprocess.Popen([exe] + argv[1:], creationflags=CREATE_SUSPENDED)
    hp = k32.OpenProcess(0x1F0FFF, False, proc.pid)
    target = Target(hp, exe)
    winmm = ctypes.WinDLL("winmm")
    winmm.timeBeginPeriod(1)
    handles, cycles, bases = {}, {}, {}
    new_threads(hp, handles)
    for ht in list(handles.values()):
        k32.ResumeThread(ht)
    start = last_threads = time.perf_counter()
    buf = ctypes.create_string_buffer(1232 + 16)  # CONTEXT, 16-byte aligned
    ctx = (ctypes.addressof(buf) + 15) & ~15
    stacks = collections.Counter()
    c = U64()
    tick = start
    while proc.poll() is None:
        now = time.perf_counter()
        if now - last_threads > 0.01:
            new_threads(hp, handles)
            last_threads = now
        for tid, ht in list(handles.items()):
            if not k32.QueryThreadCycleTime(ht, ctypes.byref(c)):
                continue
            # Suspending a thread costs it some cycles too, so a waiting one is not quite idle.
            busy = c.value - cycles.get(tid, 0) > IDLE_CYCLES
            cycles[tid] = c.value
            if not busy:
                continue
            if k32.SuspendThread(ht) == 0xFFFFFFFF:
                k32.CloseHandle(handles.pop(tid))
                continue
            ctypes.c_uint32.from_address(ctx + CTX_FLAGS).value = CONTEXT_FULL
            ok = k32.GetThreadContext(ht, ctx)
            if ok:
                if tid not in bases:
                    bases[tid] = target.stack_base(ht)
                target.copy_stack(U64.from_address(ctx + CTX_RSP).value, bases[tid])
            k32.ResumeThread(ht)
            frames = target.walk(ht, ctx, depth) if ok else []
            if frames:
                stacks[tuple(frames)] += 1
        tick += interval
        delay = tick - time.perf_counter()
        if delay > 0:
            time.sleep(delay)
        else:
            tick = time.perf_counter()
    seconds = time.perf_counter() - start
    winmm.timeEndPeriod(1)
    for ht in handles.values():
        k32.CloseHandle(ht)
    return target, stacks, seconds, proc.returncode


def is_wait(name):
    return name.startswith(("Nt", "Zw")) and ("Wait" in name or "Delay" in name or "Remove" in name)


def report(target, stacks, seconds, args, out):
    names, lines = {}, {}

    def nm(addr, caller):
        # A caller's address is its return address, just past the call: look up the call itself.
        a = addr - 1 if caller else addr
        if a not in names:
            names[a] = target.name(a)
        return names[a]

    def ln(addr, caller):
        a = addr - 1 if caller else addr
        if a not in lines:
            loc = target.line(a)
            lines[a] = f"{loc}  {nm(addr, caller)}" if loc else nm(addr, caller)
        return lines[a]

    selfc, incl, fstacks = collections.Counter(), collections.Counter(), collections.Counter()
    selfl, incll, lstacks = collections.Counter(), collections.Counter(), collections.Counter()
    folded = collections.Counter()
    n = exe_frames = exe_lines = 0
    for frames, k in stacks.items():
        fn = [nm(a, i > 0) for i, a in enumerate(frames)]
        if is_wait(fn[0]):
            continue
        n += k
        selfc[fn[0]] += k
        for x in set(fn):
            incl[x] += k
        if args.stacks:
            fstacks["  <  ".join(fn[:args.stacks])] += k
        if args.folded:
            folded[";".join(reversed(fn))] += k
        if dbg.SymGetModuleBase64(target.sym, frames[0]) == target.exe_base:
            exe_frames += k
            exe_lines += k if target.line(frames[0]) else 0
        if args.lines:
            lf = [ln(a, i > 0) for i, a in enumerate(frames)]
            selfl[lf[0]] += k
            for x in set(lf):
                incll[x] += k
            if args.stacks:
                lstacks["  <  ".join(lf[:args.stacks])] += k

    def table(title, counter):
        print(f"\n== {title} ==", file=out)
        for key, v in counter.most_common(args.top):
            text = f"{100 * v / n:6.1f}%  {key}"
            if args.width and len(text) > args.width:
                text = text[:args.width - 3] + "..."
            print(text, file=out)

    print(f"\n{n} samples in {seconds:.2f} s", file=out)
    if not n:
        return
    table("self: time in the function itself", selfc)
    table("inclusive: time in the function and what it calls", incl)
    if args.lines:
        table("self by line (innermost source line, then its function)", selfl)
        table("inclusive by line", incll)
    if args.stacks:
        table(f"stacks: innermost {args.stacks} frames", fstacks)
        if args.lines:
            table(f"stacks by line: innermost {args.stacks} frames", lstacks)
    if args.folded:
        with open(args.folded, "w", encoding="utf-8") as f:
            for key, v in folded.items():
                f.write(f"{key} {v}\n")
    if exe_frames and exe_lines < exe_frames // 2:
        print("\nsampler: the exe's pdb has no line tables (debug = \"line-tables-only\" in Cargo.toml's release"
              " profile, and the pdb beside the exe), so names may be wrong too", file=sys.stderr)


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--top", type=int, default=25, help="rows per table (default 25)")
    p.add_argument("--lines", action="store_true", help="also group by source line")
    p.add_argument("--stacks", type=int, default=0, metavar="K",
                   help="also count the innermost K frames of each sample as one stack")
    p.add_argument("--folded", metavar="FILE",
                   help="write every stack, outermost first, as 'a;b;c count' lines (flame graph input)")
    p.add_argument("--width", type=int, default=150, help="cut rows to this many columns (0: never)")
    p.add_argument("--depth", type=int, default=128, help="frames to walk per sample (default 128)")
    p.add_argument("--interval", type=float, default=1.0, help="milliseconds between samples (default 1)")
    p.add_argument("--out", metavar="FILE", help="write the report here instead of stdout")
    p.add_argument("program", nargs=argparse.REMAINDER, help="the exe and its arguments")
    args = p.parse_args()
    if not args.program:
        p.error("no program to run")
    target, stacks, seconds, code = sample(args.program, args.interval / 1000, args.depth)
    sys.stdout.flush()
    if args.out:
        with open(args.out, "w", encoding="utf-8") as out:
            report(target, stacks, seconds, args, out)
    else:
        report(target, stacks, seconds, args, sys.stdout)
    sys.exit(code)


if __name__ == "__main__":
    main()
