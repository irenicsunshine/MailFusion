export interface EmailHeader {
  id: string;
  subject: string;
  from: string;
  date: string;
  snippet: string;
  is_read: boolean;
}

export interface Attachment {
  id: string;
  name: string;
  size: number;
  content_type: string;
}

export interface EmailBody {
  html: string | null;
  plain: string | null;
  attachments: Attachment[];
}

export interface OutlookEmail {
  id: string;
  subject: string;
  from: string;
  date: string;
  snippet: string;
  is_read: boolean;
  conversation_id: string;
}
