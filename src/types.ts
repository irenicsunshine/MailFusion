export interface EmailHeader {
  id: string;
  subject: string;
  from: string;
  date: string;
  snippet: string;
}

export interface EmailBody {
  html: string | null;
  plain: string | null;
}

export interface OutlookEmail {
  id: string;
  subject: string;
  from: string;
  date: string;
  snippet: string;
  is_read: boolean;
}
