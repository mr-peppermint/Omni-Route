import { t } from "./i18n.svelte";

// Errore tecnico -> messaggio in linguaggio comune (§6.7 della spec).
// Mai un codice HTTP grezzo come messaggio principale: quello va nel log
// e nel dettaglio espandibile, non qui.

export type FriendlyMessage = {
  text: string;
  action?: string;
};

const PATTERNS: { test: RegExp; message: FriendlyMessage }[] = [
  {
    test: /attesa risposta 200.*ricevuto/i,
    message: { text: "Il server ha restituito una risposta inattesa. Controlla che il link punti direttamente al file." },
  },
  {
    test: /scaricati \d+ byte, attesi \d+|risposta troncata/i,
    message: { text: "Il download si è interrotto prima di completarsi. Controlla la connessione e riprova." },
  },
  {
    test: /errore di streaming|transport error|timeout di connessione|connessione fallita/i,
    message: { text: "La connessione al file è stata interrotta. Controlla la rete e riprova." },
  },
  {
    test: /atteso 206.*ricevuto 200|risorsa probabilmente cambiata/i,
    message: {
      text: "This site does not allow splitting the download. I will use a single connection: slower, but the file will arrive intact.",
    },
  },
  {
    test: /\b403\b/,
    message: {
      text: "The link has expired. Copy a fresh link from the site: I will resume where we left off, without starting over.",
    },
  },
  {
    test: /etag divergente/i,
    message: {
      text: "One connection is receiving a different version of the file. I will carry on with the others so the download is not corrupted.",
    },
  },
  {
    test: /\b429\b|\b503\b|too many requests|service unavailable/i,
    message: {
      text: "The site is rate-limiting downloads. I will slow down and retry automatically.",
    },
  },
  {
    test: /irraggiungibile dopo troppi tentativi/i,
    message: {
      text: "I cannot download part of the file on any available connection.",
      action: "Retry",
    },
  },
  {
    test: /il file sul sito è cambiato|risorsa cambiata/i,
    message: {
      text: "The file on the site has changed since you started. Start over?",
      action: "Yes / No",
    },
  },
  {
    test: /annullato dall'utente/i,
    message: {
      text: "Download cancelled.",
    },
  },
];

/** Traduce un messaggio d'errore tecnico (dal backend Rust, italiano
 * anch'esso) nel testo da mostrare come messaggio principale. Se nessun
 * pattern combacia, il testo tecnico stesso resta come fallback — meglio
 * mostrare qualcosa di vero che nascondere l'errore, ma il dettaglio
 * tecnico va comunque preferito nel log espandibile, non qui. */
function translate(message: FriendlyMessage): FriendlyMessage {
  return { text: t(message.text), action: message.action ? t(message.action) : undefined };
}

export function friendlyMessage(technicalError: string): FriendlyMessage {
  for (const { test, message } of PATTERNS) {
    if (test.test(technicalError)) return translate(message);
  }
  return { text: technicalError };
}

/** Link scomparso a metà download (§6.7, §4.8) — non deriva da un
 * pattern sul messaggio d'errore (quello resta un Transport generico),
 * va costruito esplicitamente da chi osserva lo stato `offline` di un
 * link che prima era `online`. */
export function linkDisappearedMessage(linkName: string): FriendlyMessage {
  return {
    text: t("{name} is no longer connected. I am continuing with the other connections; nothing was lost.", { name: linkName }),
  };
}

export function meteredLinkPromptMessage(linkName: string): FriendlyMessage {
  return {
    text: t("{name} is metered. Use it anyway for this download?", { name: linkName }),
    action: t("Yes / No / Don't ask again"),
  };
}

export function subnetCollisionMessage(): FriendlyMessage {
  return {
    text: t(
      "Two connections share the same internal network and I cannot keep them apart. Try unplugging a phone and using its Wi-Fi hotspot instead. Otherwise I will use only the fastest connection.",
    ),
    action: t("Retry"),
  };
}
