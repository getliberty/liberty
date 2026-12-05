// Applies the malformed patches of `../malformed.jsonl` with the Go
// reference and prints one JSON line per case: the result, or the error
// (a panic counts as an error).
//
//	go test -run Malformed -v | grep '^{' > ../malformed-go.jsonl
package crosscheck

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"testing"

	"github.com/sanity-io/mendoza"
)

type malformed struct {
	Name  string          `json:"name"`
	Left  interface{}     `json:"left"`
	Patch json.RawMessage `json:"patch"`
}

func apply(c malformed) (out map[string]interface{}) {
	defer func() {
		if r := recover(); r != nil {
			out = map[string]interface{}{"name": c.Name, "error": fmt.Sprint("panic: ", r)}
		}
	}()
	var patch mendoza.Patch
	if err := json.Unmarshal(c.Patch, &patch); err != nil {
		return map[string]interface{}{"name": c.Name, "error": "decode: " + err.Error()}
	}
	result, err := mendoza.MaybeApplyPatch(c.Left, patch)
	if err != nil {
		return map[string]interface{}{"name": c.Name, "error": err.Error()}
	}
	return map[string]interface{}{"name": c.Name, "ok": result}
}

func TestMalformed(t *testing.T) {
	file, err := os.Open("../malformed.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	lines := bufio.NewScanner(file)
	for lines.Scan() {
		var c malformed
		if err := json.Unmarshal(lines.Bytes(), &c); err != nil {
			t.Fatal(err)
		}
		line, err := json.Marshal(apply(c))
		if err != nil {
			t.Fatal(err)
		}
		fmt.Println(string(line))
	}
	if err := lines.Err(); err != nil {
		t.Fatal(err)
	}
}
