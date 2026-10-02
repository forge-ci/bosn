package main

import (
	"encoding/json"
	"go/parser"
	"go/token"
	"os"
	"strconv"
	"strings"
	"testing"
)

func request(y string) []byte {
	b, _ := json.Marshal(Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{".github/workflows/ci.yml", y}}, Github: map[string]interface{}{"event": map[string]interface{}{"after": "exact"}}})
	return b
}
func workflow(strategy, condition string) string {
	return "on: push\njobs:\n  test:\n    runs-on: ubuntu-latest\n" + condition + strategy + "    steps:\n      - run: echo never executed\n"
}
func TestIncludeExcludeAndExactEmpty(t *testing.T) {
	out, e := Export(request(workflow("    strategy:\n      matrix:\n        shard: [one, two]\n        include:\n          - shard: one\n            flag: true\n          - shard: three\n        exclude:\n          - shard: two\n", "")))
	if e != nil {
		t.Fatal(e)
	}
	if len(out.Cells) != 2 {
		t.Fatalf("%+v", out)
	}
	tuples := map[string]bool{}
	for _, c := range out.Cells {
		b, _ := json.Marshal(c.Matrix.Tuple)
		tuples[string(b)] = true
		if c.Condition != "enabled" || len(c.CallPath) != 1 {
			t.Fatal(c)
		}
	}
	if !tuples[`{"flag":true,"shard":"one"}`] || !tuples[`{"shard":"three"}`] {
		t.Fatal(tuples)
	}
	out, e = Export(request(workflow("    strategy:\n      matrix: {}\n", "")))
	if e != nil || out.Cells[0].Matrix.Kind != "exact" {
		t.Fatal(out, e)
	}
	b, _ := json.Marshal(out)
	if !strings.Contains(string(b), `"tuple":{}`) {
		t.Fatal(string(b))
	}
	out, e = Export(request(workflow("", "")))
	if e != nil || out.Cells[0].Matrix.Kind != "no_matrix" {
		t.Fatal(out, e)
	}
}
func TestRefuseMalformedAndExpansion(t *testing.T) {
	for _, y := range []string{
		"on: push\non: pull_request\njobs: {}\n",
		"on: push\njobs: &jobs {}\n",
		workflow("    strategy:\n      matrix:\n        include: [bad]\n", ""),
		workflow("    strategy:\n      matrix:\n        shard: [1.2]\n", ""),
		workflow("    strategy:\n      matrix:\n        shard: []\n", ""),
	} {
		if _, e := Export(request(y)); e == nil {
			t.Fatalf("accepted %s", y)
		}
	}
	values := strings.Repeat("x,", 64) + "x"
	if _, e := Export(request(workflow("    strategy:\n      matrix:\n        a: ["+values+"]\n        b: ["+values+"]\n", ""))); e == nil {
		t.Fatal("unbounded product")
	}
}
func TestConditionsUnavailableNeverGuessed(t *testing.T) {
	for _, tc := range []struct{ expr, want string }{{"github.event.after == 'exact'", "enabled"}, {"github.event.after == 'wrong'", "skipped"}, {"github.event.missing == null", "unresolved"}, {"needs.build.outputs.x == 'yes'", "unresolved"}, {"success()", "unresolved"}, {"hashFiles('**') != ''", "unresolved"}, {"runner.os == 'Linux'", "unresolved"}} {
		o, e := Export(request(workflow("", "    if: "+tc.expr+"\n")))
		if e != nil || o.Cells[0].Condition != tc.want {
			t.Fatal(tc, o, e)
		}
	}
}
func TestDynamicMatrixNeedsAndReusableUnresolved(t *testing.T) {
	for _, y := range []string{
		workflow("    strategy:\n      matrix: ${{ fromJSON(inputs.matrix) }}\n", ""),
		"on: push\njobs:\n  call:\n    uses: ./.github/workflows/reuse.yml\n",
		"on: push\njobs:\n  call:\n    uses: owner/repo/.github/workflows/reuse.yml@sha\n",
		workflow("    strategy:\n      matrix:\n        shard: ['${{ inputs.shard }}']\n", ""),
	} {
		o, e := Export(request(y))
		if e != nil || o.Cells[0].Condition != "unresolved" {
			t.Fatal(o, e)
		}
	}
}
func TestDeterminismAndBounds(t *testing.T) {
	raw := request(workflow("    strategy:\n      matrix:\n        b: [1, 2]\n        a: [false, true]\n", ""))
	a, e := Export(raw)
	if e != nil {
		t.Fatal(e)
	}
	b, e := Export(raw)
	if e != nil {
		t.Fatal(e)
	}
	x, _ := json.Marshal(a)
	y, _ := json.Marshal(b)
	if string(x) != string(y) {
		t.Fatal("non deterministic")
	}
	if _, e := Export(make([]byte, maxInput+1)); e == nil {
		t.Fatal("input bound")
	}
}
func TestJSONDuplicatesBoundsAndReusableCallIdentity(t *testing.T) {
	if _, e := Export([]byte(`{"schema_version":1,"schema_version":1}`)); e == nil {
		t.Fatal("duplicate JSON accepted")
	}
	in := Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{".github/workflows/root.yml", "on: push\njobs:\n  first:\n    uses: ./.github/workflows/leaf.yml\n  second:\n    uses: ./.github/workflows/leaf.yml\n"}}}
	b, _ := json.Marshal(in)
	out, e := Export(b)
	if e != nil || len(out.Cells) != 2 {
		t.Fatal(out, e)
	}
	if out.Cells[0].CallPath[0].Job == out.Cells[1].CallPath[0].Job {
		t.Fatal("call paths collapsed")
	}
	for _, c := range out.Cells {
		if c.Condition != "unresolved" {
			t.Fatal(c)
		}
	}
	for _, y := range []string{workflow("    strategy:\n      matrix: null\n", ""), workflow("    strategy:\n      matrix: bad\n", "")} {
		if _, e := Export(request(y)); e == nil {
			t.Fatal("malformed matrix")
		}
	}
}
func TestNeedsAndRunnerExpressionsNeverEnabled(t *testing.T) {
	raw := request("on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n  dependent:\n    needs: build\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n  dynamic:\n    runs-on: ${{ inputs.runner }}\n    steps: [{run: echo fixture}]\n")
	out, e := Export(raw)
	if e != nil {
		t.Fatal(e)
	}
	for _, c := range out.Cells {
		if c.Job != "build" && c.Condition != "unresolved" {
			t.Fatal(c)
		}
	}
}

func TestExporterDoesNotImportExecutionOrNetworkFacades(t *testing.T) {
	source, e := os.ReadFile("main.go")
	if e != nil {
		t.Fatal(e)
	}
	file, e := parser.ParseFile(token.NewFileSet(), "main.go", source, parser.ImportsOnly)
	if e != nil {
		t.Fatal(e)
	}
	for _, i := range file.Imports {
		p, _ := strconv.Unquote(i.Path.Value)
		if strings.HasPrefix(p, "net/") || p == "os/exec" || strings.Contains(p, "/runner") || strings.Contains(p, "/container") || strings.Contains(p, "/cmd") {
			t.Fatal("execution facade imported", p)
		}
	}
	if strings.Contains(string(source), "NewWorkflowPlanner(") || strings.Contains(string(source), "NewPlanExecutor(") {
		t.Fatal("filesystem or execution planner called")
	}
	if strings.Contains(string(source), "HashFiles:") {
		t.Fatal("filesystem hash evaluator configured")
	}
}
func TestWorkflowPathsAndIncludeOnly(t *testing.T) {
	in := Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{".github/workflows/one.yml", workflow("", "")}, {".github/workflows/two.yml", workflow("", "")}}}
	b, _ := json.Marshal(in)
	out, e := Export(b)
	if e != nil || len(out.Cells) != 2 || out.Cells[0].Workflow == out.Cells[1].Workflow {
		t.Fatal(out, e)
	}
	out, e = Export(request(workflow("    strategy:\n      matrix:\n        include:\n          - shard: first\n          - shard: second\n", "")))
	if e != nil || len(out.Cells) != 2 {
		t.Fatal(out, e)
	}
	if _, e := Export(request(workflow("    strategy:\n      matrix:\n        shard: [one]\n        exclude:\n          - missing: one\n", ""))); e == nil {
		t.Fatal("foreign exclude axis")
	}
}

func TestStandaloneParentPathRefused(t *testing.T) {
	if safePath("..") {
		t.Fatal("standalone parent path accepted")
	}
	in := Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{"..", workflow("", "")}}}
	raw, _ := json.Marshal(in)
	if _, err := Export(raw); err == nil {
		t.Fatal("unsafe workflow path exported")
	}
}
func localInventory(root, leaf string) []byte {
	b, _ := json.Marshal(Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{".github/workflows/root.yml", root}, {".github/workflows/leaf.yml", leaf}}})
	return b
}
func TestLocalReusableRepeatedLeavesAndCallerMatrix(t *testing.T) {
	root := "on: push\njobs:\n  first:\n    uses: ./.github/workflows/leaf.yml\n  second:\n    uses: ./.github/workflows/leaf.yml\n    strategy:\n      matrix:\n        shard: [one, two]\n"
	leaf := "on: workflow_call\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n"
	out, e := Export(localInventory(root, leaf))
	if e != nil {
		t.Fatal(e)
	}
	if len(out.Cells) != 3 {
		t.Fatalf("expected three physical leaf invocations: %+v", out)
	}
	keys := map[string]bool{}
	for _, c := range out.Cells {
		if c.Workflow != ".github/workflows/leaf.yml" || c.Condition != "enabled" || len(c.CallPath) != 2 {
			t.Fatal(c)
		}
		b, _ := json.Marshal(c.CallPath)
		if keys[string(b)] {
			t.Fatal("collapsed call identity")
		}
		keys[string(b)] = true
	}
}
func TestLocalReusableCycleMissingAndInputs(t *testing.T) {
	cycle := "on: [push, workflow_call]\njobs:\n  recurse:\n    uses: ./.github/workflows/root.yml\n"
	b, _ := json.Marshal(Input{Version: 1, Event: "push", Workflows: []WorkflowInput{{".github/workflows/root.yml", cycle}}})
	if _, e := Export(b); e == nil {
		t.Fatal("cycle accepted")
	}
	leaf := "on:\n  workflow_call:\n    inputs:\n      enabled:\n        type: boolean\n        required: true\njobs:\n  test:\n    if: inputs.enabled\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n"
	for _, tc := range []struct{ with, condition string }{{"    with:\n      enabled: true\n", "enabled"}, {"    with:\n      enabled: false\n", "skipped"}, {"", "unresolved"}, {"    with:\n      enabled: ${{ needs.build.outputs.enabled }}\n", "unresolved"}} {
		root := "on: push\njobs:\n  call:\n    uses: ./.github/workflows/leaf.yml\n" + tc.with
		out, e := Export(localInventory(root, leaf))
		if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != tc.condition {
			t.Fatal(tc, out, e)
		}
	}
	missing := "on: push\njobs:\n  call:\n    uses: ./.github/workflows/missing.yml\n"
	out, e := Export(localInventory(missing, leaf))
	if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != "unresolved" {
		t.Fatal(out, e)
	}
}
func TestLocalReusableBoundaries(t *testing.T) {
	leaf := "on: workflow_call\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n"
	for _, extra := range []string{"    needs: build\n", "    secrets: inherit\n"} {
		root := "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n  call:\n    uses: ./.github/workflows/leaf.yml\n" + extra
		out, e := Export(localInventory(root, leaf))
		if e != nil {
			t.Fatal(e)
		}
		found := false
		for _, c := range out.Cells {
			if c.Workflow == ".github/workflows/leaf.yml" {
				found = true
				if c.Condition != "unresolved" {
					t.Fatal(c)
				}
			}
		}
		if !found {
			t.Fatal("missing leaf")
		}
	}
	root := "on: push\njobs:\n  call:\n    uses: ./.github/workflows/leaf.yml\n"
	out, e := Export(localInventory(root, "on: pull_request\njobs:\n  test:\n    runs-on: ubuntu-latest\n"))
	if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != "unresolved" {
		t.Fatal(out, e)
	}
	inventory := []WorkflowInput{}
	for i := 0; i < 9; i++ {
		event := "workflow_call"
		if i == 0 {
			event = "push"
		}
		body := "on: " + event + "\njobs:\n  call:\n    uses: ./.github/workflows/w" + strconv.Itoa(i+1) + ".yml\n"
		inventory = append(inventory, WorkflowInput{".github/workflows/w" + strconv.Itoa(i) + ".yml", body})
	}
	b, _ := json.Marshal(Input{Version: 1, Event: "push", Workflows: inventory})
	if _, e := Export(b); e == nil {
		t.Fatal("closure depth accepted")
	}
}
func TestLocalReusableMixedCaseBooleans(t *testing.T) {
	for _, literal := range []string{"True", "TRUE", "true"} {
		leaf := "on:\n  workflow_call:\n    inputs:\n      enabled:\n        type: boolean\n        required: " + literal + "\njobs:\n  test:\n    if: '!inputs.enabled'\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n"
		root := "on: push\njobs:\n  call:\n    uses: ./.github/workflows/leaf.yml\n"
		out, e := Export(localInventory(root, leaf))
		if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != "unresolved" {
			t.Fatalf("required %s: %+v %v", literal, out, e)
		}
		out, e = Export(localInventory(root+"    with:\n      enabled: "+literal+"\n", leaf))
		if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != "skipped" {
			t.Fatalf("value %s: %+v %v", literal, out, e)
		}
	}
	for _, literal := range []string{"False", "FALSE"} {
		leaf := "on:\n  workflow_call:\n    inputs:\n      enabled:\n        type: boolean\n        required: " + literal + "\njobs:\n  test:\n    if: '!inputs.enabled'\n    runs-on: ubuntu-latest\n    steps: [{run: echo fixture}]\n"
		root := "on: push\njobs:\n  call:\n    uses: ./.github/workflows/leaf.yml\n    with:\n      enabled: " + literal + "\n"
		out, e := Export(localInventory(root, leaf))
		if e != nil || len(out.Cells) != 1 || out.Cells[0].Condition != "enabled" {
			t.Fatal(literal, out, e)
		}
	}
}
