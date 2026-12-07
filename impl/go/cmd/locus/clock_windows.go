//go:build windows

package main

import (
	"syscall"
	"unsafe"
)

// Go's monotonic clock on Windows advances only on the system timer tick (about 0.5 ms), too coarse
// for timing puzzle parts, so read the high-resolution performance counter instead.
var (
	kernel32  = syscall.NewLazyDLL("kernel32.dll")
	procQPC   = kernel32.NewProc("QueryPerformanceCounter")
	procQPF   = kernel32.NewProc("QueryPerformanceFrequency")
	qpcPerSec int64
)

func init() {
	procQPF.Call(uintptr(unsafe.Pointer(&qpcPerSec)))
}

func nowTicks() int64 {
	var t int64
	procQPC.Call(uintptr(unsafe.Pointer(&t)))
	return t
}

// elapsedMs is the time since start in milliseconds, to the microsecond.
func elapsedMs(start int64) float64 {
	us := (nowTicks() - start) * 1_000_000 / qpcPerSec
	return float64(us) / 1000
}
