import {
  createContext,
  useContext,
  useEffect,
  useState,
  useSyncExternalStore,
} from "react"

import { WS_URL } from "@/lib/config"
import { type ConnectionState, WireroomSocket } from "@/lib/ws"

const SocketContext = createContext<WireroomSocket | null>(null)

/** Owns the single dashboard WebSocket for the app's lifetime. */
export function SocketProvider({
  children,
  url = WS_URL,
}: {
  children: React.ReactNode
  url?: string
}) {
  const [socket] = useState(() => new WireroomSocket({ url }))
  useEffect(() => {
    socket.start()
    return () => socket.stop()
  }, [socket])
  return (
    <SocketContext.Provider value={socket}>{children}</SocketContext.Provider>
  )
}

export function useSocket(): WireroomSocket {
  const socket = useContext(SocketContext)
  if (!socket) throw new Error("useSocket must be used inside <SocketProvider>")
  return socket
}

export function useConnectionState(): ConnectionState {
  const socket = useSocket()
  return useSyncExternalStore(
    (notify) => socket.onState(notify),
    () => socket.state
  )
}
