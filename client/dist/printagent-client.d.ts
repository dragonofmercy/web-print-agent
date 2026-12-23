export interface PrinterInfo {
    name: string;
    isDefault: boolean;
    status: string;
    paperSizes: string[];
    /** Paper trays. Absent before agent 0.2.0. */
    bins?: string[];
}
export interface PrintOptions {
    copies?: number;
    paperSize?: string;
    color?: boolean;
    orientation?: 'portrait' | 'landscape';
    /** `none` is single-sided, `long` and `short` name the edge the pages turn on. Agent 0.2.0 or later, like the options below. */
    duplex?: 'none' | 'long' | 'short';
    /** A tray of `PrinterInfo.bins`, or its number. Like `paperSize`, a name with a comma, a semicolon or more than 64 characters is refused. */
    bin?: string;
    /** For example `1-3,5`. */
    pages?: string;
    /** `noscale` prints at the real size. */
    scale?: 'fit' | 'shrink' | 'noscale';
}
export interface PrintRequest {
    printerName: string;
    pdfBase64: string;
    options?: PrintOptions;
}
export type JobStatus = 'Submitted' | 'Printing' | 'Completed' | 'Failed';
export interface JobEvent {
    jobId: string;
    status: JobStatus;
    error?: string;
}
export interface AgentHelloResult {
    agentVersion: string;
    capabilities: string[];
    jobEventsSupported: boolean;
}
export interface PrintAgentOptions {
    portRange?: number[];
    /** Longest wait for the answer to any request. 75 seconds by default, longer than the 60 seconds of the authorization prompt. */
    handshakeTimeoutMs?: number;
    reconnectInitialDelayMs?: number;
    reconnectMaxDelayMs?: number;
    clientVersion?: string;
}
type EventName = 'job.statusChanged' | 'printers.changed' | 'open' | 'close';
type EventListener = (data: any) => void;
export declare class PrintAgent {
    private opts;
    private ws;
    private nextId;
    private pending;
    private listeners;
    private reconnectDelay;
    private reconnectTimer?;
    constructor(options?: PrintAgentOptions);
    connect(): Promise<AgentHelloResult>;
    private start;
    private rejectPending;
    getLocalPrinters(): Promise<PrinterInfo[]>;
    print(req: PrintRequest): Promise<{
        jobId: string;
    }>;
    getJobStatus(jobId: string): Promise<{
        status: JobStatus;
        error?: string;
    }>;
    on(event: EventName, listener: EventListener): void;
    private emit;
    private openSocket;
    private tryOpen;
    private request;
    private handleMessage;
    private scheduleReconnect;
    private cancelReconnect;
    private reconnect;
}
export declare class RpcError extends Error {
    code: number;
    constructor(code: number, message: string);
}
export {};
