// act-graph is a bounded documentary planner. It cannot execute workflows.
package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path"
	"sort"
	"strings"
	"unicode"

	"github.com/nektos/act/pkg/exprparser"
	"github.com/nektos/act/pkg/model"
	"github.com/rhysd/actionlint"
	"gopkg.in/yaml.v3"
)

const maxInput = 1 << 20
const maxCells = 4096
const actCommit = "48822e4a7722a1c43621218a9d5ae705fc395679"

type WorkflowInput struct {
	Path string `json:"path"`
	YAML string `json:"yaml"`
}
type Input struct {
	Version   int                    `json:"schema_version"`
	Event     string                 `json:"event_name"`
	Workflows []WorkflowInput        `json:"workflows"`
	Github    map[string]interface{} `json:"github"`
	Inputs    map[string]interface{} `json:"inputs"`
	Vars      map[string]string      `json:"vars"`
}
type Matrix struct {
	Kind  string                 `json:"kind"`
	Tuple map[string]interface{} `json:"tuple"`
}
type Call struct {
	Workflow string `json:"workflow"`
	Job      string `json:"job"`
}
type Cell struct {
	CallPath  []Call   `json:"call_path"`
	Workflow  string   `json:"workflow"`
	Job       string   `json:"job"`
	Runner    []string `json:"runner_labels"`
	Matrix    Matrix   `json:"matrix"`
	Condition string   `json:"condition"`
	Reasons   []string `json:"unresolved_reasons,omitempty"`
	Needs     []string `json:"needs"`
}
type Output struct {
	Version         int    `json:"schema_version"`
	ActCommit       string `json:"act_commit"`
	DeclarationOnly bool   `json:"declaration_only"`
	Cells           []Cell `json:"cells"`
}

func main() {
	b, e := io.ReadAll(io.LimitReader(os.Stdin, maxInput+1))
	if e == nil && len(b) > maxInput {
		e = errors.New("input byte limit")
	}
	var out Output
	if e == nil {
		out, e = Export(b)
	}
	if e != nil {
		fmt.Fprintln(os.Stderr, "act-graph:", e)
		os.Exit(2)
	}
	b, e = json.Marshal(out)
	if e != nil || len(b) > 4<<20 {
		fmt.Fprintln(os.Stderr, "act-graph: output byte limit")
		os.Exit(2)
	}
	_, _ = os.Stdout.Write(append(b, '\n'))
}
func Export(raw []byte) (out Output, err error) {
	// Upstream matrix includes use assertions: malformed inputs must never reach them.
	defer func() {
		if recover() != nil {
			out = Output{}
			err = errors.New("unsupported upstream planner shape")
		}
	}()
	if len(raw) > maxInput {
		return out, errors.New("input byte limit")
	}
	if e := validateJSON(raw); e != nil {
		return out, e
	}
	var in Input
	d := json.NewDecoder(bytes.NewReader(raw))
	d.DisallowUnknownFields()
	d.UseNumber()
	if err = d.Decode(&in); err != nil {
		return
	}
	if d.Decode(new(interface{})) != io.EOF {
		return out, errors.New("trailing JSON")
	}
	for _, v := range []interface{}{in.Github, in.Inputs, in.Vars} {
		if e := contextBound(v, 0, new(int)); e != nil {
			return out, e
		}
	}
	// Match Act's JSON event decoder only after bounding numeric precision.
	for _, m := range []*map[string]interface{}{&in.Github, &in.Inputs} {
		b, _ := json.Marshal(*m)
		if e := json.Unmarshal(b, m); e != nil {
			return out, e
		}
	}
	if in.Version != 1 || len(in.Workflows) == 0 || len(in.Workflows) > 128 || len(in.Event) > 64 || in.Event == "" {
		return out, errors.New("unsupported input inventory")
	}
	out = Output{1, actCommit, true, []Cell{}}
	seen := map[string]bool{}
	outputBytes := 256
	for _, w := range in.Workflows {
		if !safePath(w.Path) || seen[w.Path] || len(w.YAML) > 256<<10 {
			return Output{}, errors.New("unsafe, repeated or oversized workflow")
		}
		seen[w.Path] = true
		root, e := validateYAML(w.YAML)
		if e != nil {
			return Output{}, e
		}
		// The structural planner does not need job-if. Preserve raw predicates for
		// explicit unresolved evaluation, instead of upstream schema rejecting an
		// unsupported evaluator function before it can be reported documentary.
		var projected yaml.Node
		_ = yaml.Unmarshal([]byte(w.YAML), &projected)
		jobs := lookup(projected.Content[0], "jobs")
		if jobs != nil {
			for i := 1; i < len(jobs.Content); i += 2 {
				job := jobs.Content[i]
				if job.Kind == yaml.MappingNode {
					for k := 0; k < len(job.Content); k += 2 {
						if job.Content[k].Value == "if" {
							job.Content = append(job.Content[:k], job.Content[k+2:]...)
							break
						}
					}
				}
			}
		}
		projection, _ := yaml.Marshal(&projected)
		planner, e := model.NewSingleWorkflowPlanner(w.Path, bytes.NewReader(projection))
		if e != nil {
			return Output{}, e
		}
		plan, e := planner.PlanEvent(in.Event)
		if e != nil {
			return Output{}, e
		}
		for _, stage := range plan.Stages {
			for _, run := range stage.Runs {
				j := run.Job()
				rawJob := lookup(lookup(root, "jobs"), run.JobID)
				matrices, reasons, e := matricesFor(j, rawJob)
				if e != nil {
					return Output{}, e
				}
				labels := j.RunsOn()
				if rn := lookup(rawJob, "runs-on"); rn != nil && rn.Kind == yaml.MappingNode {
					reasons = append(reasons, "runner_group_shape")
				}
				if len(labels) > 32 {
					return Output{}, errors.New("runner label bound")
				}
				for _, label := range labels {
					if len(label) > 128 || label == "" || strings.Contains(label, "${{") {
						reasons = append(reasons, "runner_expression_or_shape")
					}
				}
				if len(labels) == 0 {
					reasons = append(reasons, "runner_unavailable")
				}
				if j.Uses != "" {
					reasons = append(reasons, "reusable_workflow_not_expanded")
				}
				needs := j.Needs()
				sort.Strings(needs)
				if len(needs) > 0 {
					reasons = append(reasons, "needs_runtime_state")
				}
				for _, m := range matrices {
					c := Cell{[]Call{{w.Path, run.JobID}}, w.Path, run.JobID, labels, m, "enabled", append([]string{}, reasons...), needs}
					if predicate := lookup(rawJob, "if"); len(c.Reasons) == 0 && predicate != nil {
						if predicate.Kind != yaml.ScalarNode {
							c.Reasons = append(c.Reasons, "condition_shape")
						} else {
							c.Condition, e = condition(predicate.Value, in)
							if e != nil {
								c.Reasons = append(c.Reasons, e.Error())
							}
						}
					}
					if len(c.Reasons) > 0 {
						c.Condition = "unresolved"
						sort.Strings(c.Reasons)
					}
					encoded, _ := json.Marshal(c)
					outputBytes += len(encoded) + 1
					if outputBytes > 4<<20 {
						return Output{}, errors.New("aggregate output byte limit")
					}
					out.Cells = append(out.Cells, c)
					if len(out.Cells) > maxCells {
						return Output{}, errors.New("cell expansion bound")
					}
				}
			}
		}
	}
	sort.Slice(out.Cells, func(i, j int) bool {
		a, _ := json.Marshal(out.Cells[i])
		b, _ := json.Marshal(out.Cells[j])
		return string(a) < string(b)
	})
	return out, nil
}
func safePath(p string) bool {
	return len(p) > 0 && len(p) <= 1024 && !strings.ContainsAny(p, "\\\x00") && strings.IndexFunc(p, unicode.IsControl) < 0 && !strings.HasPrefix(p, "/") && path.Clean(p) == p && p != "." && p != ".." && !strings.HasPrefix(p, "../")
}
func validateYAML(raw string) (*yaml.Node, error) {
	var doc yaml.Node
	d := yaml.NewDecoder(strings.NewReader(raw))
	if e := d.Decode(&doc); e != nil {
		return nil, e
	}
	if d.Decode(new(yaml.Node)) != io.EOF {
		return nil, errors.New("multiple YAML documents")
	}
	nodes := 0
	var walk func(*yaml.Node, int) error
	walk = func(n *yaml.Node, depth int) error {
		nodes++
		if depth > 16 || nodes > 16384 || len(n.Value) > 32768 {
			return errors.New("YAML structural bound")
		}
		if n.Kind == yaml.AliasNode || n.Anchor != "" {
			return errors.New("YAML aliases unsupported")
		}
		if n.Kind == yaml.MappingNode {
			keys := map[string]bool{}
			for i := 0; i < len(n.Content); i += 2 {
				k := n.Content[i]
				if k.Kind != yaml.ScalarNode || k.Tag != "!!str" || keys[k.Value] {
					return errors.New("duplicate or complex YAML key")
				}
				keys[k.Value] = true
			}
		}
		for _, c := range n.Content {
			if e := walk(c, depth+1); e != nil {
				return e
			}
		}
		return nil
	}
	if e := walk(&doc, 0); e != nil {
		return nil, e
	}
	if len(doc.Content) != 1 || doc.Content[0].Kind != yaml.MappingNode {
		return nil, errors.New("workflow must be mapping")
	}
	return doc.Content[0], nil
}
func lookup(n *yaml.Node, key string) *yaml.Node {
	if n == nil || n.Kind != yaml.MappingNode {
		return nil
	}
	for i := 0; i < len(n.Content); i += 2 {
		if n.Content[i].Value == key {
			return n.Content[i+1]
		}
	}
	return nil
}
func matricesFor(j *model.Job, raw *yaml.Node) ([]Matrix, []string, error) {
	n := lookup(lookup(raw, "strategy"), "matrix")
	if n == nil {
		return []Matrix{{Kind: "no_matrix"}}, nil, nil
	}
	if n.Kind != yaml.MappingNode {
		if n.Kind == yaml.ScalarNode && strings.Contains(n.Value, "${{") {
			return []Matrix{{Kind: "unresolved"}}, []string{"dynamic_matrix"}, nil
		}
		return nil, nil, errors.New("matrix must be object or unresolved expression")
	}
	if len(n.Content)/2 > 32 {
		return nil, nil, errors.New("matrix axis bound")
	}
	product := 1
	includes := 0
	for i := 0; i < len(n.Content); i += 2 {
		key, v := n.Content[i].Value, n.Content[i+1]
		if len(key) == 0 || len(key) > 64 || strings.ContainsRune(key, 0) {
			return nil, nil, errors.New("matrix key bound")
		}
		if v.Kind != yaml.SequenceNode {
			return nil, nil, errors.New("matrix axis must be array")
		}
		if key == "include" || key == "exclude" {
			if len(v.Content) > maxCells {
				return nil, nil, errors.New("include/exclude bound")
			}
			if key == "include" {
				includes = len(v.Content)
			}
			for _, entry := range v.Content {
				if entry.Kind != yaml.MappingNode {
					return nil, nil, errors.New("include/exclude must contain objects")
				}
			}
		} else {
			if len(v.Content) == 0 {
				return nil, nil, errors.New("empty matrix axis")
			}
			if product > maxCells/len(v.Content) {
				return nil, nil, errors.New("matrix product bound")
			}
			product *= len(v.Content)
		}
		var validate func(*yaml.Node, int) error
		validate = func(x *yaml.Node, depth int) error {
			if depth > 8 {
				return errors.New("matrix depth bound")
			}
			if x.Kind == yaml.MappingNode {
				for i := 0; i < len(x.Content); i += 2 {
					k := x.Content[i].Value
					if k == "" || len(k) > 64 || strings.IndexFunc(k, unicode.IsControl) >= 0 {
						return errors.New("matrix nested key bound")
					}
				}
			}
			if x.Kind == yaml.ScalarNode && x.Tag != "!!str" && x.Tag != "!!int" && x.Tag != "!!bool" && x.Tag != "!!null" {
				return errors.New("matrix scalar type unsupported")
			}
			if strings.Contains(x.Value, "${{") {
				return errors.New("matrix expression unsupported")
			}
			for _, c := range x.Content {
				if e := validate(c, depth+1); e != nil {
					return e
				}
			}
			return nil
		}
		if e := validate(v, 0); e != nil {
			if e.Error() == "matrix expression unsupported" {
				return []Matrix{{Kind: "unresolved"}}, []string{"dynamic_matrix"}, nil
			}
			return nil, nil, e
		}
	}
	if product+includes > maxCells {
		return nil, nil, errors.New("matrix expansion bound")
	}
	ms, e := j.GetMatrixes()
	if e != nil {
		return nil, nil, e
	}
	out := []Matrix{}
	for _, m := range ms {
		if len(m) > 32 {
			return nil, nil, errors.New("tuple axis bound")
		}
		if e := contextBound(m, 0, new(int)); e != nil {
			return nil, nil, e
		}
		b, e := json.Marshal(m)
		if e != nil || len(b) > 32768 {
			return nil, nil, errors.New("matrix tuple byte/type bound")
		}
		out = append(out, Matrix{"exact", m})
	}
	return out, nil, nil
}
func condition(expression string, in Input) (string, error) {
	if len(expression) > 4096 {
		return "", errors.New("condition_bound")
	}
	text := strings.TrimSpace(strings.TrimSuffix(strings.TrimPrefix(strings.TrimSpace(expression), "${{"), "}}"))
	parser := actionlint.NewExprParser()
	tree, e := parser.Parse(actionlint.NewExprLexer(text + "}}"))
	if e != nil {
		return "", errors.New("condition_parse")
	}
	unresolved := false
	nodes := 0
	roots := map[string]interface{}{"github": in.Github, "inputs": in.Inputs, "vars": in.Vars}
	var available func(actionlint.ExprNode) (interface{}, bool)
	available = func(n actionlint.ExprNode) (interface{}, bool) {
		switch v := n.(type) {
		case *actionlint.VariableNode:
			val, ok := roots[v.Name]
			return val, ok
		case *actionlint.ObjectDerefNode:
			receiver, ok := available(v.Receiver)
			if !ok {
				return nil, false
			}
			switch m := receiver.(type) {
			case map[string]interface{}:
				for k, value := range m {
					if strings.EqualFold(k, v.Property) {
						return value, true
					}
				}
			case map[string]string:
				for k, value := range m {
					if strings.EqualFold(k, v.Property) {
						return value, true
					}
				}
			}
			return nil, false
		default:
			return nil, false
		}
	}
	actionlint.VisitExprNode(tree, func(n, _ actionlint.ExprNode, enter bool) {
		if !enter {
			return
		}
		nodes++
		switch v := n.(type) {
		case *actionlint.VariableNode:
			if v.Name != "github" && v.Name != "inputs" && v.Name != "vars" {
				unresolved = true
			}
		case *actionlint.FuncCallNode:
			unresolved = true
		case *actionlint.ObjectDerefNode:
			if _, ok := available(v); !ok {
				unresolved = true
			}
		case *actionlint.IndexAccessNode:
			unresolved = true
		case *actionlint.ArrayDerefNode:
			unresolved = true
		}
	})
	if unresolved || nodes > 1024 {
		return "", errors.New("condition_runtime_or_function")
	}
	// Populate only caller-given JSON context. No filesystem/Git/token/runner lookup.
	b, _ := json.Marshal(in.Github)
	var gh model.GithubContext
	gd := json.NewDecoder(bytes.NewReader(b))
	gd.DisallowUnknownFields()
	if gd.Decode(&gh) != nil {
		return "", errors.New("github_context_shape")
	}
	eval := exprparser.NewInterpeter(&exprparser.EvaluationEnvironment{Github: &gh, Inputs: in.Inputs, Vars: in.Vars}, exprparser.Config{Context: "job"})
	result, evalErr := eval.Evaluate(text, exprparser.DefaultStatusCheckNone)
	if evalErr != nil || result == nil {
		return "", errors.New("condition_unavailable")
	}
	if exprparser.IsTruthy(result) {
		return "enabled", nil
	}
	return "skipped", nil
}

func validateJSON(raw []byte) error {
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber()
	nodes := 0
	var read func(int) error
	read = func(depth int) error {
		nodes++
		if depth > 16 || nodes > 20000 {
			return errors.New("JSON structural bound")
		}
		t, e := d.Token()
		if e != nil {
			return e
		}
		if delim, ok := t.(json.Delim); ok {
			switch delim {
			case '{':
				seen := map[string]bool{}
				for d.More() {
					key, e := d.Token()
					if e != nil {
						return e
					}
					k, ok := key.(string)
					if !ok || seen[k] {
						return errors.New("duplicate JSON key")
					}
					seen[k] = true
					if e := read(depth + 1); e != nil {
						return e
					}
				}
			case '[':
				for d.More() {
					if e := read(depth + 1); e != nil {
						return e
					}
				}
			default:
				return errors.New("unexpected JSON delimiter")
			}
			_, e = d.Token()
			return e
		}
		return nil
	}
	if e := read(0); e != nil {
		return e
	}
	if _, e := d.Token(); e != io.EOF {
		return errors.New("trailing JSON")
	}
	return nil
}
func contextBound(v interface{}, depth int, nodes *int) error {
	*nodes++
	if depth > 8 || *nodes > 1024 {
		return errors.New("context structural bound")
	}
	switch x := v.(type) {
	case map[string]interface{}:
		for k, v := range x {
			if k == "" || len(k) > 64 || strings.IndexFunc(k, unicode.IsControl) >= 0 {
				return errors.New("context key bound")
			}
			if e := contextBound(v, depth+1, nodes); e != nil {
				return e
			}
		}
	case map[string]string:
		for k, v := range x {
			if k == "" || len(k) > 64 || len(v) > 32768 {
				return errors.New("context string bound")
			}
		}
	case []interface{}:
		for _, v := range x {
			if e := contextBound(v, depth+1, nodes); e != nil {
				return e
			}
		}
	case string:
		if len(x) > 32768 {
			return errors.New("context string bound")
		}
	case json.Number:
		f, e := x.Float64()
		if e != nil || f > 9007199254740991 || f < -9007199254740991 {
			return errors.New("context number precision unsupported")
		}
	}
	return nil
}
