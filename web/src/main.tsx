import { createRoot } from 'react-dom/client'
import App from './App'
import { startConnection } from './store'
import './styles/main.css'
import './config/config.css'

startConnection()
createRoot(document.getElementById('root')!).render(<App />)
