//go:build !locusverify

package lang

// verifyTypes makes the VM check the operands of every typed instruction (see verify.go). Build with
// `-tags locusverify` to turn it on; off, the checks compile away.
const verifyTypes = false
