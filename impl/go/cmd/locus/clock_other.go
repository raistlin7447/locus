//go:build !windows

package main

import "time"

var epoch = time.Now()

func nowTicks() int64 { return int64(time.Since(epoch)) }

// elapsedMs is the time since start in milliseconds, to the microsecond.
func elapsedMs(start int64) float64 {
	return float64((nowTicks()-start)/1000) / 1000
}
