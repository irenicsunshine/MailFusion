import { create } from "zustand";

interface AccountStore {
  accounts: string[];
  currentAccount: string | null;
  setAccounts: (accounts: string[]) => void;
  setCurrentAccount: (email: string | null) => void;
  addAccount: (email: string) => void;
  removeAccount: (email: string) => void;
}

export const useAccountStore = create<AccountStore>((set) => ({
  accounts: [],
  currentAccount: null,

  setAccounts: (accounts) => set({ accounts }),

  setCurrentAccount: (email) => set({ currentAccount: email }),

  addAccount: (email) =>
    set((state) => ({
      accounts: state.accounts.includes(email)
        ? state.accounts
        : [...state.accounts, email],
    })),

  removeAccount: (email) =>
    set((state) => ({
      accounts: state.accounts.filter((a) => a !== email),
      currentAccount:
        state.currentAccount === email ? null : state.currentAccount,
    })),
}));
