import { createRoot } from 'react-dom/client'
import ConfigApp from './config/App'
import './styles/main.css'
import './config/config.css'

createRoot(document.getElementById('root')!).render(<ConfigApp />)
