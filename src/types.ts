export interface EmailHeader {
  id: string;
  thread_id?: string;
  subject: string;
  from: string;
  to?: string;
  date: string;
  snippet: string;
  is_read: boolean;
  thread_count?: number;
}

export interface Attachment {
  id: string;
  name: string;
  size: number;
  content_type: string;
}

export interface MeetingInfo {
  subject: string;
  start: string;
  end: string;
  location: string;
  join_url: string | null;
  web_link: string | null;
  link_status?: "join" | "event" | "none";
}

export interface DraftAttachment {
  name: string;
  data: string;
  content_type: string;
}

export interface EmailDraft {
  id: string;
  provider: "gmail" | "outlook";
  account: string | null;
  mailbox: string | null;
  to: string;
  cc: string;
  subject: string;
  body_html: string;
  quote_html: string;
  attachments: DraftAttachment[];
  created_at: string;
  updated_at: string;
}

export interface EmailBody {
  html: string | null;
  plain: string | null;
  attachments: Attachment[];
  meeting?: MeetingInfo | null;
}

export interface OutlookEmail {
  id: string;
  subject: string;
  from: string;
  date: string;
  snippet: string;
  is_read: boolean;
  conversation_id: string;
  thread_count?: number;
}

export interface BriefBullet {
  text: string;
  source_ids: string[];
  source_received_at?: string[];
}

export interface DailyBrief {
  date_key: string;
  label: string;
  email_count: number;
  bullets: BriefBullet[];
}

export interface BillItem {
  id: string;
  source_email_id: string;
  provider: "gmail" | "outlook";
  account: string;
  vendor: string;
  subject: string;
  amount?: string | null;
  due_date?: string | null;
  invoice_number?: string | null;
  received_at: string;
  confidence: number;
  status?: string | null;
}

export interface MailIntelligence {
  provider: "gmail" | "outlook";
  account: string;
  updated_at: string;
  source: "pi" | "cache" | "failed";
  ai_error?: string | null;
  summaries: DailyBrief[];
  bills: BillItem[];
}

export interface MailSyncEvent {
  provider: "gmail" | "outlook";
  account: string;
  folder: "inbox" | "sent";
  added_count: number;
  updated_at: string;
}

export interface MailIntelligenceEvent {
  provider: "gmail" | "outlook";
  account: string;
  updated_at: string;
}

export interface MailChatResponse {
  answer: string;
  source_ids: string[];
}

export interface MailChatEvent {
  provider: "gmail" | "outlook";
  account: string;
  chat_id: string;
  type: "agent_start" | "agent_end" | "text_delta" | "final" | "toolcall_start" | "tool_execution_start" | "tool_execution_end";
  delta?: string | null;
  message?: string | null;
  source_ids?: string[] | null;
}
