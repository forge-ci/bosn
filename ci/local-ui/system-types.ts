export type Metric = number | null;
export type Metrics = Partial<Record<
  "cpu_percent" | "io_delay_percent" | "load1" | "mem_used_bytes" |
  "disk_used_bytes" | "swap_used_bytes", Metric
>>;
export type Sample = Metrics & { at_ms: number };

export interface Container {
  id: string;
  name: string;
  state: string;
  status: string;
  kind?: string;
  image: string;
}

export interface ContainerDetail {
  labels: string[];
  stats?: { cpu: string; memory: string; memory_percent: string; pids: string };
}

export interface Host {
  hostname?: string;
  uptime_secs?: Metric;
  logical_cpus: number;
  mem_total_bytes?: Metric;
  disk_total_bytes?: Metric;
  swap_total_bytes?: Metric;
  load?: number[];
  cpu_model?: string;
  kernel?: string;
  disk_path: string;
  other_running_containers?: Metric;
  containers?: Container[];
}

export interface SystemReply {
  host: Host;
  latest?: Sample;
  samples: { at_ms: number; avg: Metrics; max: Metrics }[];
  range: string;
  interval_secs: number;
}

export interface Run {
  id: string;
  state: string;
  conclusion?: string;
  cancel_requested_at?: Metric;
  workspace: string;
  workflow: string;
  actor: string;
  started_at?: Metric;
  created_at: number;
  finished_at?: Metric;
}

export interface Runners {
  running: number;
  queued: number;
  limit: number;
  drained?: boolean;
}

export interface Capacity {
  engine_capacity?: { memory_bytes: number; running: boolean; cpus: number };
  engine_capacity_error?: string;
}

export interface Series {
  name: string;
  cls: string;
  value: (sample: Sample) => Metric | undefined;
}

export interface Chart {
  title: string;
  min: number;
  max?: number;
  axis: (value: number) => string;
  show: (value: number) => string;
  series: Series[];
}
