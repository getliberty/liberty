// Benchmarks the Go reference on the Liberty workloads exported by
// `cargo test -p liberty-mendoza --test it exports -- --ignored`.
//
//	WORKLOADS=<dir> go test -bench . -benchtime 2s
package crosscheck

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sort"
	"testing"

	"github.com/sanity-io/mendoza"
)

type workload struct {
	Left  interface{}     `json:"left"`
	Right interface{}     `json:"right"`
	Patch json.RawMessage `json:"patch"`
}

func load(b *testing.B) map[string]workload {
	dir := os.Getenv("WORKLOADS")
	if dir == "" {
		b.Skip("WORKLOADS is not set")
	}
	files, err := filepath.Glob(filepath.Join(dir, "*.json"))
	if err != nil {
		b.Fatal(err)
	}
	sort.Strings(files)
	out := map[string]workload{}
	for _, file := range files {
		data, err := os.ReadFile(file)
		if err != nil {
			b.Fatal(err)
		}
		var w workload
		if err := json.Unmarshal(data, &w); err != nil {
			b.Fatal(err)
		}
		name := filepath.Base(file)
		out[name[:len(name)-len(".json")]] = w
	}
	return out
}

func BenchmarkCreatePatch(b *testing.B) {
	for name, w := range load(b) {
		b.Run(name, func(b *testing.B) {
			for i := 0; i < b.N; i++ {
				if _, err := mendoza.CreatePatch(w.Left, w.Right); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

func BenchmarkApplyPatch(b *testing.B) {
	for name, w := range load(b) {
		var patch mendoza.Patch
		if err := json.Unmarshal(w.Patch, &patch); err != nil {
			b.Fatal(err)
		}
		b.Run(name, func(b *testing.B) {
			for i := 0; i < b.N; i++ {
				if _, err := mendoza.MaybeApplyPatch(w.Left, patch); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
